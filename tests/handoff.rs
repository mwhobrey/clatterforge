//! The handoff store: inert text attached to a task, kept outside the task record.

use clatterforge::{
    enrollment::namespaced_principal,
    handoff::{Handoff, Handoffs, MAX_PER_TASK, MAX_TEXT_BYTES, NewHandoff},
    mcp::{AttachHandoffRequest, McpServer},
    process::ExecutionPolicy,
    repository::git,
    service::{ClearScope, TaskService},
    store::Store,
};
use clatterforge_protocol::{HandoffKind, HandoffVerdict};
use rmcp::handler::server::wrapper::Parameters;
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

fn setup() -> (TempDir, PathBuf, String) {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]).unwrap();
    git(&repo, &["config", "core.autocrlf", "false"]).unwrap();
    fs::write(repo.join("README.md"), "# Handoff fixture\n").unwrap();
    git(&repo, &["add", "."]).unwrap();
    git(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "fixture base",
        ],
    )
    .unwrap();
    let state = dir.path().join("state");
    let (repository_id, _) = Store::open(&state).unwrap().register(&repo).unwrap();
    (dir, state, repository_id)
}

fn proposed_task(state: &Path, repository_id: &str) -> String {
    TaskService::open(state)
        .unwrap()
        .create_fake(
            repository_id,
            "Create a fixture result".into(),
            "Review a new file and its host receipt".into(),
            "hello\n".into(),
            16384,
            ExecutionPolicy::new(Path::new(env!("CARGO_BIN_EXE_clatterforge"))).unwrap(),
        )
        .unwrap()
        .id
}

fn reviewable_task(state: &Path, repository_id: &str) -> String {
    let id = proposed_task(state, repository_id);
    let mut service = TaskService::open(state).unwrap();
    let task = service.detail(&id, None).unwrap();
    let task = service
        .approve(&id, task.revision, &task.assignment_digest, "human")
        .unwrap();
    let outcome = service.run(&id, task.revision).unwrap();
    assert_eq!(outcome.detail.status, "awaiting_review");
    id
}

fn report(task_id: &str, text: &str) -> NewHandoff {
    NewHandoff {
        task_id: task_id.into(),
        kind: HandoffKind::Report,
        text: text.into(),
        verdict: None,
        evidence_digest: None,
        in_reply_to: None,
        idempotency_key: None,
        author: "agent".into(),
    }
}

fn attach(state: &Path, new: NewHandoff) -> Handoff {
    Handoffs::open(state).unwrap().attach(new).unwrap().handoff
}

fn refusal(state: &Path, new: NewHandoff) -> String {
    let error = Handoffs::open(state).unwrap().attach(new).unwrap_err();
    format!("{error:#}")
}

fn files(state: &Path, task_id: &str) -> usize {
    fs::read_dir(state.join("handoff-artifacts").join(task_id)).map_or(0, |d| d.count())
}

#[test]
fn attaching_leaves_the_task_untouched_and_a_pending_review_valid() {
    let (_dir, state, repository_id) = setup();
    let id = reviewable_task(&state, &repository_id);
    let before = TaskService::open(&state)
        .unwrap()
        .detail(&id, None)
        .unwrap();
    let digest = before.evidence_digest.clone().unwrap();

    let first = attach(&state, report(&id, "What I did.\n"));
    let verdict = attach(
        &state,
        NewHandoff {
            kind: HandoffKind::Verdict,
            verdict: Some(HandoffVerdict::Blocked),
            evidence_digest: Some(digest.clone()),
            in_reply_to: Some(first.id.clone()),
            author: "reviewer".into(),
            ..report(&id, "Do not merge.")
        },
    );

    let mut service = TaskService::open(&state).unwrap();
    let after = service.detail(&id, None).unwrap();
    assert_eq!(after.status, before.status);
    assert_eq!(after.revision, before.revision);
    assert_eq!(after.assignment_digest, before.assignment_digest);
    assert_eq!(after.evidence_digest, before.evidence_digest);

    let store = Handoffs::open(&state).unwrap();
    assert_eq!(store.list(&id).unwrap(), [first.clone(), verdict.clone()]);
    assert_eq!(store.text(&id, &first.id).unwrap(), b"What I did.\n");
    assert_eq!(verdict.author, "reviewer");

    // The revision and digest read before attaching still decide the task.
    let accepted = service
        .review(&id, before.revision, &digest, "human", true)
        .unwrap();
    assert_eq!(accepted.status, "accepted");
}

#[test]
fn the_same_key_returns_the_same_handoff_and_never_replaces_it() {
    let (_dir, state, repository_id) = setup();
    let id = proposed_task(&state, &repository_id);
    let keyed = |text: &str| NewHandoff {
        idempotency_key: Some("round-1".into()),
        ..report(&id, text)
    };
    let mut store = Handoffs::open(&state).unwrap();
    let first = store.attach(keyed("first")).unwrap();
    assert!(!first.replayed);
    let again = store.attach(keyed("first")).unwrap();
    assert!(again.replayed);
    assert_eq!(again.handoff, first.handoff);

    assert!(refusal(&state, keyed("second")).contains("different handoff"));
    assert_eq!(store.text(&id, &first.handoff.id).unwrap(), b"first");
    assert_eq!(files(&state, &id), 1);

    // The key belongs to its author; someone else's identical key is their own.
    let other = attach(
        &state,
        NewHandoff {
            author: "someone else".into(),
            ..keyed("second")
        },
    );
    assert_ne!(other.id, first.handoff.id);
}

#[test]
fn oversize_malformed_and_misdirected_handoffs_are_refused_and_leave_nothing() {
    let (_dir, state, repository_id) = setup();
    let id = proposed_task(&state, &repository_id);
    let elsewhere = proposed_task(&state, &repository_id);
    let foreign = attach(&state, report(&elsewhere, "on another task"));

    let base = report(&id, "text");
    for (bad, why) in [
        (report(&id, &"x".repeat(MAX_TEXT_BYTES + 1)), "the limit is"),
        (report(&id, " \n"), "empty"),
        (
            NewHandoff {
                author: " ".into(),
                ..base.clone()
            },
            "author",
        ),
        (
            NewHandoff {
                kind: HandoffKind::Verdict,
                ..base.clone()
            },
            "needs verdict",
        ),
        (
            NewHandoff {
                verdict: Some(HandoffVerdict::Pass),
                ..base.clone()
            },
            "only a handoff of kind verdict",
        ),
        (
            NewHandoff {
                evidence_digest: Some("latest".into()),
                ..base.clone()
            },
            "evidence_digest",
        ),
        (
            NewHandoff {
                in_reply_to: Some(foreign.id.clone()),
                ..base.clone()
            },
            "in_reply_to",
        ),
        (report("no-such-task", "text"), "no task id matches"),
    ] {
        let message = refusal(&state, bad);
        assert!(message.contains(why), "expected {why:?}, got: {message}");
    }
    let store = Handoffs::open(&state).unwrap();
    assert!(store.list(&id).unwrap().is_empty());
    assert_eq!(files(&state, &id), 0);
    assert_eq!(files(&state, "no-such-task"), 0);
    assert!(
        store.text(&id, &foreign.id).is_err(),
        "a handoff is only readable through its own task"
    );

    attach(&state, report(&id, &"x".repeat(MAX_TEXT_BYTES)));
}

#[test]
fn a_task_holds_a_bounded_number_of_handoffs() {
    let (_dir, state, repository_id) = setup();
    let id = proposed_task(&state, &repository_id);
    let mut store = Handoffs::open(&state).unwrap();
    for n in 0..MAX_PER_TASK {
        store.attach(report(&id, &format!("note {n}"))).unwrap();
    }
    assert!(refusal(&state, report(&id, "one too many")).contains("the limit"));
    assert_eq!(store.list(&id).unwrap().len(), MAX_PER_TASK);
    assert_eq!(files(&state, &id), MAX_PER_TASK);
}

#[test]
fn text_edited_on_disk_is_refused() {
    let (_dir, state, repository_id) = setup();
    let id = proposed_task(&state, &repository_id);
    let handoff = attach(&state, report(&id, "original"));
    let path = state
        .join("handoff-artifacts")
        .join(&id)
        .join(format!("{}.txt", handoff.id));
    fs::write(path, "tampered").unwrap();
    let error = Handoffs::open(&state)
        .unwrap()
        .text(&id, &handoff.id)
        .unwrap_err();
    assert!(error.to_string().contains("changed on disk"), "{error:#}");
}

#[test]
fn deleting_or_clearing_a_task_removes_its_handoffs_and_no_others() {
    let (_dir, state, repository_id) = setup();
    let kept = proposed_task(&state, &repository_id);
    let deleted = proposed_task(&state, &repository_id);
    let cleared = reviewable_task(&state, &repository_id);
    for id in [&kept, &deleted, &cleared] {
        attach(&state, report(id, "report"));
        assert_eq!(files(&state, id), 1);
    }

    let mut service = TaskService::open(&state).unwrap();
    service.delete_task(&deleted).unwrap();
    let review = service.detail(&cleared, None).unwrap();
    service
        .review(
            &cleared,
            review.revision,
            &review.evidence_digest.unwrap(),
            "human",
            true,
        )
        .unwrap();
    service.clear_tasks(ClearScope::Done).unwrap();

    let store = Handoffs::open(&state).unwrap();
    for id in [&deleted, &cleared] {
        assert!(store.list(id).unwrap().is_empty());
        assert!(!state.join("handoff-artifacts").join(id).exists());
    }
    assert_eq!(store.list(&kept).unwrap().len(), 1);
    assert_eq!(files(&state, &kept), 1);
    assert!(refusal(&state, report(&deleted, "too late")).contains("no task id matches"));
}

fn request(task_id: &str, kind: HandoffKind, text: &str) -> AttachHandoffRequest {
    AttachHandoffRequest {
        task_id: task_id.into(),
        kind,
        text: text.into(),
        verdict: (kind == HandoffKind::Verdict).then_some(HandoffVerdict::Pass),
        evidence_digest: None,
        in_reply_to: None,
        idempotency_key: None,
        principal: "agent".into(),
        request_id: None,
    }
}

#[tokio::test]
async fn a_verdict_on_older_evidence_is_flagged_as_not_current() {
    let (_dir, state, repository_id) = setup();
    let id = reviewable_task(&state, &repository_id);
    let digest = TaskService::open(&state)
        .unwrap()
        .detail(&id, None)
        .unwrap()
        .evidence_digest
        .unwrap();
    let server = McpServer::open(state).unwrap();
    let mut current = Vec::new();
    for (kind, reviewed) in [
        (HandoffKind::Verdict, Some(digest.clone())),
        (HandoffKind::Verdict, Some("0".repeat(64))),
        (HandoffKind::Verdict, None),
        (HandoffKind::Report, Some(digest)),
    ] {
        let response = server
            .conductor_attach_handoff(Parameters(AttachHandoffRequest {
                evidence_digest: reviewed,
                ..request(&id, kind, "Looks right.")
            }))
            .await
            .unwrap()
            .0;
        current.push(response.current);
    }
    assert_eq!(current, [Some(true), Some(false), None, None]);
}

#[tokio::test]
async fn attaching_over_stdio_replays_a_key_and_never_edits_or_writes_as_an_enrolled_client() {
    let (_dir, state, repository_id) = setup();
    let id = proposed_task(&state, &repository_id);
    let server = McpServer::open(state.clone()).unwrap();
    let keyed = |text: &str| AttachHandoffRequest {
        idempotency_key: Some("k".into()),
        ..request(&id[..8], HandoffKind::Report, text)
    };
    let first = server
        .conductor_attach_handoff(Parameters(keyed("first")))
        .await
        .unwrap()
        .0;
    assert_eq!(first.task_id, id, "a prefix resolves to the full id");
    let again = server
        .conductor_attach_handoff(Parameters(keyed("first")))
        .await
        .unwrap()
        .0;
    assert!(again.replayed && again.handoff_id == first.handoff_id);

    let invalid = rmcp::model::ErrorCode::INVALID_PARAMS;
    for (refused, why) in [
        (keyed("rewritten"), "different handoff"),
        (
            request(&id, HandoffKind::Note, &"x".repeat(MAX_TEXT_BYTES + 1)),
            "the limit is",
        ),
    ] {
        let error = server
            .conductor_attach_handoff(Parameters(refused))
            .await
            .err()
            .unwrap();
        assert_eq!(error.code, invalid, "{error:?}");
        assert!(error.message.contains(why), "{error:?}");
    }
    let forged = AttachHandoffRequest {
        principal: namespaced_principal("someone"),
        ..request(&id, HandoffKind::Note, "not me")
    };
    let error = server
        .conductor_attach_handoff(Parameters(forged))
        .await
        .err()
        .unwrap();
    assert!(error.message.contains("enrolled client"), "{error:?}");

    let store = Handoffs::open(&state).unwrap();
    assert_eq!(store.list(&id).unwrap().len(), 1);
    assert_eq!(store.text(&id, &first.handoff_id).unwrap(), b"first");
}
