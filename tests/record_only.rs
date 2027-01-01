//! Record-only tasks: work done outside Clatterforge that still needs a task to hold its
//! handoffs. Nothing may ever approve, run or retry one.

use clatterforge::{
    authorization::{ExecutionMode, Grants, Operation},
    handoff::Handoffs,
    mcp::{
        AttachHandoffRequest, CancelTaskRequest, DecisionRequest, GetTaskRequest, McpServer,
        ResumeRequest, ScheduleTaskRequest, SubmitTaskRequest, TaskIdRequest,
    },
    now,
    repository::{Repository, git},
    service::TaskService,
    store::{FakeOutcome, RECORD_ONLY, Store},
};
use clatterforge_protocol::HandoffKind;
use rmcp::handler::server::wrapper::Parameters;
use serde_json::{Value, json};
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
    fs::write(repo.join("README.md"), "# Record-only fixture\n").unwrap();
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

fn submission(repository_id: &str) -> SubmitTaskRequest {
    serde_json::from_value(json!({
        "backend": RECORD_ONLY,
        "principal": "agent",
        "repository_id": repository_id,
        "objective": "Fix the parser by hand",
        "acceptance": "Reviewed outside Clatterforge",
        "workflow_id": "outside",
        "idempotency_key": "1",
    }))
    .unwrap()
}

fn commit_more(repo: &Path) {
    fs::write(repo.join("README.md"), "# Changed since registration\n").unwrap();
    git(
        repo,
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
            "-am",
            "later work",
        ],
    )
    .unwrap();
}

/// A grant that covers every operation in the mode that skips every prompt still must not
/// move a record. It holds a handoff, can be closed, and `resume` refuses it throughout.
#[tokio::test]
async fn a_record_holds_handoffs_and_closes_but_nothing_ever_runs_it() {
    let (dir, state, repository_id) = setup();
    let repo = dir.path().join("repo");
    let identity = Repository::inspect(&repo).unwrap().identity;
    Grants::open(&state)
        .unwrap()
        .create(
            "agent",
            &identity,
            vec![RECORD_ONLY.into()],
            vec![
                Operation::Submit,
                Operation::Approve,
                Operation::Reject,
                Operation::Resume,
            ],
            ExecutionMode::HoldMyBeer,
            "mike",
            5,
            now() + 30 * 60_000,
        )
        .unwrap();
    let grants = || serde_json::to_value(Grants::open(&state).unwrap().list().unwrap()).unwrap();
    let grants_before = grants();
    let server = McpServer::open(state.clone()).unwrap();

    let submitted = server
        .conductor_submit_task(Parameters(submission(&repository_id)))
        .await
        .unwrap()
        .0;
    assert!(submitted.authorization.is_empty());
    assert_eq!(submitted.task["status"], "awaiting_approval");
    assert_eq!(submitted.task["kind"], "record");
    let task_id = submitted.task["id"].as_str().unwrap().to_string();
    let again = server
        .conductor_submit_task(Parameters(submission(&repository_id)))
        .await
        .unwrap()
        .0;
    assert!(again.replayed && again.task["id"] == submitted.task["id"]);

    server
        .conductor_attach_handoff(Parameters(AttachHandoffRequest {
            task_id: task_id.clone(),
            kind: HandoffKind::Report,
            text: "Done by hand.".into(),
            verdict: None,
            evidence_digest: None,
            in_reply_to: None,
            idempotency_key: None,
            principal: "agent".into(),
            request_id: None,
        }))
        .await
        .unwrap();
    let get = || async {
        server
            .conductor_get_task(Parameters(GetTaskRequest {
                task_id: task_id.clone(),
                preview_bytes: None,
                request_id: None,
            }))
            .await
            .unwrap()
            .0
    };
    let task = get().await;
    assert_eq!(task.metadata["handoffs"].as_array().unwrap().len(), 1);

    let requirements = server
        .conductor_get_approval_requirements(Parameters(TaskIdRequest {
            task_id: task_id.clone(),
            principal: Some("agent".into()),
            request_id: None,
        }))
        .await
        .unwrap()
        .0;
    assert!(!requirements.approval_required);
    assert!(requirements.decision_stage.is_none() && requirements.covered_by_grant.is_none());

    let revision = task.task["revision"].as_u64().unwrap();
    let decision = || {
        Parameters(DecisionRequest {
            task_id: task_id.clone(),
            revision,
            digest: task.task["assignment_digest"].as_str().unwrap().into(),
            principal: "agent".into(),
            comments: vec![],
            request_id: None,
        })
    };
    let resume = |revision: u64| {
        Parameters(ResumeRequest {
            task_id: task_id.clone(),
            revision,
            principal: Some("agent".into()),
            request_id: None,
        })
    };
    for refused in [
        server.conductor_approve(decision()).await.err(),
        server.conductor_reject(decision()).await.err(),
        server.conductor_resume(resume(revision)).await.err(),
    ] {
        let refused = refused.expect("a record takes no decision and never runs");
        assert!(refused.message.contains("record-only"), "{refused:?}");
    }
    let schedule = ScheduleTaskRequest {
        submission: submission(&repository_id),
        not_before_ms: now(),
        repeat_every_ms: None,
        max_occurrences: None,
        request_id: None,
    };
    assert!(
        server
            .conductor_schedule_task(Parameters(schedule))
            .await
            .is_err()
    );

    // An emergency stop has nothing to stop here, so it leaves the record open.
    let mut service = TaskService::open(&state).unwrap();
    let stopped = service.stop_all("mike", "test").unwrap();
    assert!(stopped.cancelled.is_empty() && stopped.not_cancelled.is_empty());
    service.resume("mike", "test").unwrap();
    assert_eq!(get().await.task["revision"], json!(revision));

    let cancel = |revision: u64| {
        Parameters(CancelTaskRequest {
            task_id: task_id.clone(),
            revision,
            principal: Some("agent".into()),
            request_id: None,
        })
    };
    let closed = server
        .conductor_cancel_task(cancel(revision))
        .await
        .unwrap()
        .0;
    assert_eq!(closed.task["status"], "cancelled");
    let record = Store::open(&state).unwrap().task(&task_id).unwrap();
    assert_eq!(record.closed.unwrap().by, "agent");
    assert!(
        server
            .conductor_cancel_task(cancel(revision + 1))
            .await
            .is_err()
    );
    assert!(server.conductor_resume(resume(revision + 1)).await.is_err());
    let task = get().await;
    assert_eq!(task.metadata["handoffs"].as_array().unwrap().len(), 1);
    assert_eq!(task.task["attempts"], json!([]));

    assert_eq!(grants(), grants_before, "no grant was used");
    for made_by_a_run in ["workspaces", "artifacts"] {
        assert!(!state.join(made_by_a_run).exists(), "{made_by_a_run}");
    }

    service.delete_task(&task_id).unwrap();
    assert!(
        Handoffs::open(&state)
            .unwrap()
            .list(&task_id)
            .unwrap()
            .is_empty()
    );
}

/// The same refusals below MCP, where the CLI, HTTP and grants all end up.
#[test]
fn every_engine_entry_point_refuses_a_record() {
    let (dir, state, repository_id) = setup();
    // Outside work commits to the repository. Recording it must still be possible.
    commit_more(&dir.path().join("repo"));
    let mut store = Store::open(&state).unwrap();
    let record = |store: &mut Store| {
        store.create_record(&repository_id, "Outside work".into(), "Reviewed".into())
    };
    let task = record(&mut store).unwrap();
    let digest = task.assignment.digest().unwrap();
    for refused in [
        store.approve(&task.id, 1, &digest, "mike"),
        store.run(&task.id, 1),
        store.retry(&task.id, 1, "mike"),
        store.revise(&task.id, 1, "x".into(), FakeOutcome::Success),
    ] {
        let error = refused.unwrap_err();
        assert!(error.to_string().contains("record-only"), "{error:#}");
    }
    assert!(
        task.assignment.validate().is_err(),
        "a build without record-only support refuses to run it by its own rules"
    );
    assert!(store.review(&task.id, 1, &digest, "mike", true).is_err());

    store.cancel(&task.id, 1, "mike").unwrap();
    assert!(store.retry(&task.id, 2, "mike").is_err());
    assert!(
        store
            .create_record(&repository_id, " ".into(), "x".into())
            .is_err()
    );
    let (full, over) = ("x".repeat(4096), "x".repeat(4097));
    for (objective, acceptance) in [(&over, &full), (&full, &over)] {
        let error = store
            .create_record(&repository_id, objective.clone(), acceptance.clone())
            .unwrap_err();
        assert!(error.to_string().contains("4096"), "{error:#}");
    }
    store
        .create_record(&repository_id, full.clone(), full)
        .unwrap();

    // Tasks stored before `closed` existed still load, and unclosed ones do not carry it.
    let open: Value = serde_json::to_value(record(&mut store).unwrap()).unwrap();
    assert!(open.get("closed").is_none());
}
