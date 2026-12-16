use clatterforge::{
    agent_preset::AgentPresets,
    agentlet::{Capability, Definition},
    agents::{
        AgentBackend, AgentStatus, Agents, AgyAgentPolicy, GrokAgentPolicy, LocalAgentPolicy,
    },
    codex::{CodexPolicy, Executable, PinnedCommand},
    coordination::Coordination,
    council::{CouncilMode, CouncilStatus, Councils},
    onboard::standard_testgen_definition,
    repository::git,
    stop::GlobalStop,
    workflow::{Workflows, builtin_router_config},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use tempfile::TempDir;

fn canonical_tempdir() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = clatterforge::repository::canonical(dir.path()).unwrap();
    (dir, root)
}

fn council_worker() -> &'static Path {
    static FIXTURE: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    &FIXTURE
        .get_or_init(|| {
            let (dir, dir_root) = canonical_tempdir();
            let exe = dir_root.join("council_worker.exe");
            assert!(
                Command::new("rustc")
                    .args([
                        "--edition",
                        "2024",
                        "tests/fixtures/council_worker.rs",
                        "-o"
                    ])
                    .arg(&exe)
                    .status()
                    .unwrap()
                    .success()
            );
            (dir, exe)
        })
        .1
}

struct MockOllama {
    url: String,
    requests: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl MockOllama {
    fn new(responses: Vec<String>) -> Self {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = thread::spawn(move || {
            let mut n = 0;
            while !stopping.load(Ordering::SeqCst) {
                let Some(mut req) = server.recv_timeout(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                let body = match req.url() {
                    "/api/tags" => {
                        json!({"models":[{"name":"gemma4:fixture","digest":"a".repeat(64)}]})
                            .to_string()
                    }
                    "/api/chat" => {
                        let mut input = String::new();
                        req.as_reader().read_to_string(&mut input).unwrap();
                        seen.lock()
                            .unwrap()
                            .push(serde_json::from_str(&input).unwrap());
                        let text = &responses[n.min(responses.len() - 1)];
                        n += 1;
                        format!(
                            "{}\n{}\n",
                            json!({"message":{"content":text},"done":false}),
                            json!({"message":{"content":""},"done":true,"done_reason":"stop"})
                        )
                    }
                    other => panic!("unexpected mock ollama endpoint: {other}"),
                };
                let _ = req.respond(tiny_http::Response::from_string(body));
            }
        });
        Self {
            url,
            requests,
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for MockOllama {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

struct Harness {
    _dir: TempDir,
    repo: PathBuf,
    state: PathBuf,
    codex_home: PathBuf,
}

fn git_commit(repo: &Path, message: &str) {
    git(repo, &["add", "."]).unwrap();
    git(
        repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.com",
            "-c",
            "core.hooksPath=",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            message,
        ],
    )
    .unwrap();
}

fn setup_harness() -> Harness {
    let (dir, root) = canonical_tempdir();
    let repo = root.join("repo");
    let state = root.join("state");
    let codex_home = root.join("codex-home");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&state).unwrap();
    fs::create_dir_all(&codex_home).unwrap();

    let empty_hooks = root.join("empty-hooks");
    fs::create_dir_all(&empty_hooks).unwrap();
    git(&repo, &["init"]).unwrap();
    git(
        &repo,
        &[
            "config",
            "core.hooksPath",
            empty_hooks.to_str().expect("UTF-8 hooks path"),
        ],
    )
    .unwrap();
    fs::write(repo.join(".gitignore"), "ignored.log\n").unwrap();
    fs::write(repo.join("a.txt"), "stub-a").unwrap();
    fs::write(repo.join("test_contract.txt"), "stub-test").unwrap();
    fs::write(repo.join("contract.txt"), "acceptance-contract").unwrap();
    git_commit(&repo, "initial commit");

    Harness {
        _dir: dir,
        repo,
        state,
        codex_home,
    }
}

fn codex_backend(h: &Harness, model: &str) -> AgentBackend {
    let exe = council_worker();
    let verifier = PinnedCommand {
        executable: Executable::new(exe).unwrap(),
        args: vec!["--verify".into()],
    };
    AgentBackend::Codex(CodexPolicy::inspect(exe, &h.codex_home, model.into(), verifier).unwrap())
}

fn grok_backend(model: &str) -> AgentBackend {
    AgentBackend::Grok(GrokAgentPolicy::inspect(council_worker(), model.into()).unwrap())
}

fn agy_backend(model: &str) -> AgentBackend {
    AgentBackend::Agy(AgyAgentPolicy::inspect(council_worker(), model.into()).unwrap())
}

fn local_backend(ollama: &MockOllama) -> AgentBackend {
    let clatterforge_bin = Path::new(env!("CARGO_BIN_EXE_clatterforge"));
    AgentBackend::Local(
        LocalAgentPolicy::inspect(
            clatterforge_bin,
            ollama.url.clone(),
            "gemma4:fixture".into(),
            Some("a".repeat(64)),
        )
        .unwrap(),
    )
}

fn add_preset(h: &Harness, name: &str, backend: AgentBackend, allowed_files: Vec<String>) {
    let mut presets = AgentPresets::open(&h.state).unwrap();
    presets
        .create(
            name,
            h.repo.clone(),
            backend,
            allowed_files,
            vec!["contract.txt".into()],
            council_worker().to_path_buf(),
            vec!["--verify".into()],
            15_000,
            15_000,
            None,
            "fixture",
        )
        .unwrap();
}

#[test]
fn mode_a_planning_council_promotes_to_operator_plan_and_feeds_testgen() {
    let h = setup_harness();
    let ollama = MockOllama::new(vec![
        json!({
            "schema_version": 1,
            "summary": "Local Round 1 scrutiny",
            "assumptions_to_verify": ["a.txt must reject empty slice"],
            "proposed_steps_or_findings": ["Validate boundary before writing"],
            "risks": ["Missing null guard"],
            "falsification_cases": ["local boundary check on null input"]
        })
        .to_string(),
        json!({
            "schema_version": 1,
            "summary": "Local Round 2 cross-examination",
            "agreements": ["Require non-vacuous testgen first"],
            "challenges": [{
                "target_seat": "codex-seat",
                "claim": "Audit boundary checks in a.txt",
                "critique": "Must also verify oversized allocation limit",
                "evidence": "input brief constraints"
            }],
            "unresolved_disputes": [],
            "falsification_cases": [
                "empty input returns Err",
                "local boundary check on null input"
            ]
        })
        .to_string(),
    ]);

    add_preset(
        &h,
        "codex-seat",
        codex_backend(&h, "gpt-5"),
        vec!["a.txt".into()],
    );
    add_preset(
        &h,
        "grok-seat",
        grok_backend("grok-code"),
        vec!["a.txt".into()],
    );
    add_preset(
        &h,
        "local-seat",
        local_backend(&ollama),
        vec!["a.txt".into()],
    );

    // Bind testgen and implementer workflow presets.
    let testgen_def = standard_testgen_definition();
    let impl_def = Definition {
        schema_version: 1,
        id: "implementer".into(),
        version: 1,
        purpose: "Implement a.txt".into(),
        instructions: "Edit a.txt cleanly".into(),
        capability: Capability::EditApprovedFiles,
        completion_gate: false,
        require_review_evidence: false,
        error_grammars: Vec::new(),
    };
    {
        let mut presets = AgentPresets::open(&h.state).unwrap();
        presets
            .create(
                "base-testgen",
                h.repo.clone(),
                codex_backend(&h, "gpt-5"),
                vec!["test_contract.txt".into()],
                vec!["contract.txt".into()],
                council_worker().to_path_buf(),
                vec!["--verify".into()],
                15_000,
                15_000,
                None,
                "fixture",
            )
            .unwrap();
        presets
            .bind_agentlet("base-testgen", "wf-testgen", testgen_def, "fixture")
            .unwrap();
        presets
            .bind_agentlet("codex-seat", "wf-impl", impl_def, "fixture")
            .unwrap();
    }

    let mut workflows = Workflows::open(&h.state).unwrap();
    workflows
        .create_profile(
            "council-wf-profile".into(),
            builtin_router_config(&h.state),
            vec![
                ("wf-testgen".into(), "Write failing contract tests".into()),
                ("wf-impl".into(), "Implement a.txt".into()),
            ],
            3,
            15_000,
            "fixture".into(),
        )
        .unwrap();
    let wf = workflows
        .create(
            "council-wf-profile",
            "Implement parser with boundary checks".into(),
            "Independent verifier passes".into(),
        )
        .unwrap();
    let initial_digest = wf.assignment.digest().unwrap();

    // Create, approve, and run a 2-round Planning Council across Codex + Grok + Local Ollama.
    let mut councils = Councils::open(&h.state).unwrap();
    let council = councils
        .create_planning(
            &wf.id,
            &[
                "codex-seat=auditor".into(),
                "grok-seat=falsifier".into(),
                "local-seat=guardian".into(),
            ],
            2,
            "alice",
        )
        .unwrap();
    assert_eq!(council.status, CouncilStatus::AwaitingApproval);

    assert!(
        councils
            .approve(&council.id, "stale-digest", "alice")
            .is_err(),
        "stale approval digest must fail"
    );
    let approval_digest = councils.approval_digest(&council).unwrap();
    councils
        .approve(&council.id, &approval_digest, "alice")
        .unwrap();

    let completed = councils.run(&council.id, "alice").unwrap();
    assert_eq!(completed.status, CouncilStatus::Round2Complete);
    assert_eq!(completed.round1_runs.len(), 3);
    assert_eq!(completed.round2_runs.len(), 3);
    for run in completed
        .round1_runs
        .iter()
        .chain(completed.round2_runs.iter())
    {
        assert_eq!(
            run.status, "succeeded",
            "seat {} failed: {:?}",
            run.seat_id, run.error
        );
        assert!(run.zero_diff_passed);
        assert!(run.contract_valid);
        assert!(run.artifact.is_some());
    }

    // Verify Local Ollama seat received inlined Round 1 peer reports in Round 2.
    let ollama_reqs = ollama.requests.lock().unwrap();
    assert_eq!(ollama_reqs.len(), 2);
    let r2_user = ollama_reqs[1]["messages"][1]["content"].as_str().unwrap();
    let r2_payload: Value = serde_json::from_str(r2_user).unwrap();
    let peers = r2_payload["peer_round1_reports"].as_array().unwrap();
    assert_eq!(peers.len(), 2);

    // Verify repository lease is released and metrics/dossier look right.
    let identity = clatterforge::repository::Repository::inspect(&h.repo)
        .unwrap()
        .identity;
    assert_eq!(
        Coordination::open(&h.state)
            .unwrap()
            .holder(&identity)
            .unwrap(),
        None
    );

    let view = councils.view(&council.id).unwrap();
    assert_eq!(view["metrics"]["process_completed"], 6);
    assert_eq!(view["metrics"]["guardrail_zero_diff_passed"], 6);
    assert_eq!(view["metrics"]["guardrail_contract_valid"], 6);
    assert!(
        view["metrics"]["unresolved_disputes_count"]
            .as_u64()
            .unwrap()
            >= 1
    );
    let preview = view["dossier_preview"].as_str().unwrap();
    let disputes_pos = preview.find("## Unresolved Disputes").unwrap();
    let cases_pos = preview.find("## Falsification Cases").unwrap();
    assert!(disputes_pos < cases_pos, "disputes must surface first");

    // Promote dossier into the awaiting-approval workflow.
    let promoted = councils.promote(&council.id, "alice").unwrap();
    assert_eq!(promoted.status, CouncilStatus::Promoted);

    let wf_after = workflows.get(&wf.id).unwrap();
    let plan = wf_after.assignment.operator_plan.as_ref().unwrap();
    assert_eq!(plan.source, format!("council:{}", council.id));
    assert!(
        plan.falsification_cases
            .iter()
            .any(|c| c == "empty input returns Err")
    );
    assert_ne!(
        wf_after.assignment.digest().unwrap(),
        initial_digest,
        "promoted plan must bind into Assignment::digest()"
    );

    // Approve and run the workflow; council_worker asserts testgen received the promoted cases!
    let new_digest = wf_after.assignment.digest().unwrap();
    let approved_wf = workflows
        .approve(&wf.id, wf_after.revision, &new_digest, "alice")
        .unwrap();
    let ran_wf = workflows.run(&wf.id, approved_wf.revision).unwrap();
    assert_eq!(
        ran_wf.status,
        AgentStatus::AwaitingReview,
        "{:?}",
        ran_wf.error
    );
    assert_eq!(ran_wf.steps[0].worker, "wf-testgen");
    assert_eq!(
        ran_wf.steps[0].result.as_ref().unwrap()["testgen_epoch_frozen"],
        true
    );
}

#[test]
fn mode_b_review_council_inspects_candidate_tree_and_diff_and_closes() {
    let h = setup_harness();
    add_preset(&h, "impl", codex_backend(&h, "gpt-5"), vec!["a.txt".into()]);
    add_preset(&h, "codex-rev", codex_backend(&h, "gpt-5"), vec![]);
    add_preset(&h, "grok-rev", grok_backend("grok-code"), vec![]);

    let preset = AgentPresets::open(&h.state).unwrap().get("impl").unwrap();
    let mut agents = Agents::open(&h.state).unwrap();
    let task = agents
        .create(
            preset.spec(
                "AGENTLET_CONTRACT_V1 not used here; implement a.txt".into(),
                "verifier passes".into(),
            ),
            preset.backend.clone(),
        )
        .unwrap();
    // Write a real change in a.txt inside a workflow/agent task via council_worker's --verify/edit path:
    // Simpler: create an agent task with impl_def so council_worker edits a.txt and reaches AwaitingReview.
    agents.cancel(&task.id, task.revision).unwrap();

    let impl_def = Definition {
        schema_version: 1,
        id: "implementer".into(),
        version: 1,
        purpose: "Implement".into(),
        instructions: "Edit a.txt".into(),
        capability: Capability::EditApprovedFiles,
        completion_gate: false,
        require_review_evidence: false,
        error_grammars: Vec::new(),
    };
    let mut spec = preset.spec("Edit a.txt".into(), "verifier passes".into());
    spec.agentlet = Some(impl_def);
    // Use a baseline where test_contract.txt already satisfies verifier so the single task reaches AwaitingReview.
    fs::write(
        h.repo.join("test_contract.txt"),
        "frozen-council-test-contract",
    )
    .unwrap();
    git_commit(&h.repo, "ready test_contract");

    let task = agents.create(spec, preset.backend).unwrap();
    let digest = task.assignment.digest().unwrap();
    let approved = agents
        .approve(&task.id, task.revision, &digest, "alice")
        .unwrap();
    let done = agents.run(&task.id, approved.revision).unwrap();
    assert_eq!(done.status, AgentStatus::AwaitingReview, "{:?}", done.error);

    let mut councils = Councils::open(&h.state).unwrap();
    let council = councils
        .create_review(
            &done.id,
            &["codex-rev=auditor".into(), "grok-rev=falsifier".into()],
            2,
            "alice",
        )
        .unwrap();
    assert!(matches!(council.mode, CouncilMode::Review { .. }));
    assert!(council.input.candidate_tree.is_some());
    assert!(council.input.diff_artifact.is_some());
    assert_eq!(council.input.changed_files, vec!["a.txt"]);

    let d = councils.approval_digest(&council).unwrap();
    councils.approve(&council.id, &d, "alice").unwrap();
    let finished = councils.run(&council.id, "alice").unwrap();
    assert_eq!(finished.status, CouncilStatus::Round2Complete);

    assert!(
        councils.promote(&council.id, "alice").is_err(),
        "Mode B review council cannot be promoted to operator_plan"
    );
    let closed = councils.close(&council.id, "alice").unwrap();
    assert_eq!(closed.status, CouncilStatus::Closed);
}

#[test]
fn zero_diff_guardrail_fails_dirty_seat_into_round1_partial() {
    let h = setup_harness();
    add_preset(
        &h,
        "codex-clean",
        codex_backend(&h, "gpt-5"),
        vec!["a.txt".into()],
    );
    add_preset(
        &h,
        "grok-dirty",
        grok_backend("dirty-writer"),
        vec!["a.txt".into()],
    );

    // Create a dummy review target task with a diff, or a planning workflow.
    let presets = AgentPresets::open(&h.state).unwrap();
    presets
        .bind_agentlet(
            "codex-clean",
            "wf-impl",
            Definition {
                schema_version: 1,
                id: "implementer".into(),
                version: 1,
                purpose: "Impl".into(),
                instructions: "Edit".into(),
                capability: Capability::EditApprovedFiles,
                completion_gate: false,
                require_review_evidence: false,
                error_grammars: Vec::new(),
            },
            "fixture",
        )
        .unwrap();
    drop(presets);

    let mut workflows = Workflows::open(&h.state).unwrap();
    workflows
        .create_profile(
            "p".into(),
            builtin_router_config(&h.state),
            vec![("wf-impl".into(), "Impl".into())],
            2,
            15_000,
            "fixture".into(),
        )
        .unwrap();
    let wf = workflows
        .create("p", "Check dirty seat".into(), "Pass".into())
        .unwrap();

    let mut councils = Councils::open(&h.state).unwrap();
    let council = councils
        .create_planning(
            &wf.id,
            &["codex-clean".into(), "grok-dirty".into()],
            2,
            "alice",
        )
        .unwrap();
    let d = councils.approval_digest(&council).unwrap();
    councils.approve(&council.id, &d, "alice").unwrap();

    let partial = councils.run(&council.id, "alice").unwrap();
    assert_eq!(partial.status, CouncilStatus::Round1Partial);
    let clean_run = partial
        .round1_runs
        .iter()
        .find(|r| r.seat_id == "codex-clean")
        .unwrap();
    let dirty_run = partial
        .round1_runs
        .iter()
        .find(|r| r.seat_id == "grok-dirty")
        .unwrap();
    assert_eq!(clean_run.status, "succeeded");
    assert!(clean_run.zero_diff_passed);
    assert_eq!(dirty_run.status, "failed");
    assert!(!dirty_run.zero_diff_passed);
    assert!(dirty_run.artifact.is_none());
    assert!(
        dirty_run
            .error
            .as_deref()
            .unwrap()
            .contains("zero-diff guardrail failed")
    );
}

#[test]
fn partial_failure_retry_seat_and_quorum_continue_and_tamper_global_stop() {
    let h = setup_harness();
    add_preset(
        &h,
        "codex-ok",
        codex_backend(&h, "gpt-5"),
        vec!["a.txt".into()],
    );
    add_preset(
        &h,
        "grok-ok",
        grok_backend("grok-code"),
        vec!["a.txt".into()],
    );
    add_preset(
        &h,
        "agy-flaky",
        agy_backend("fail-once"),
        vec!["a.txt".into()],
    );

    {
        let presets = AgentPresets::open(&h.state).unwrap();
        presets
            .bind_agentlet(
                "codex-ok",
                "wf-impl",
                Definition {
                    schema_version: 1,
                    id: "implementer".into(),
                    version: 1,
                    purpose: "Impl".into(),
                    instructions: "Edit".into(),
                    capability: Capability::EditApprovedFiles,
                    completion_gate: false,
                    require_review_evidence: false,
                    error_grammars: Vec::new(),
                },
                "fixture",
            )
            .unwrap();
    }

    let mut workflows = Workflows::open(&h.state).unwrap();
    workflows
        .create_profile(
            "p".into(),
            builtin_router_config(&h.state),
            vec![("wf-impl".into(), "Impl".into())],
            2,
            15_000,
            "fixture".into(),
        )
        .unwrap();
    let wf = workflows
        .create("p", "Partial recovery test".into(), "Pass".into())
        .unwrap();

    // 1. Test retry_seat -> Round1Complete -> run() finishes Round 2.
    let mut councils = Councils::open(&h.state).unwrap();
    let c1 = councils
        .create_planning(
            &wf.id,
            &["codex-ok".into(), "grok-ok".into(), "agy-flaky".into()],
            2,
            "alice",
        )
        .unwrap();
    let d1 = councils.approval_digest(&c1).unwrap();
    councils.approve(&c1.id, &d1, "alice").unwrap();
    let p1 = councils.run(&c1.id, "alice").unwrap();
    assert_eq!(p1.status, CouncilStatus::Round1Partial);

    // Refusing to retry an already succeeded seat.
    assert!(councils.retry_seat(&c1.id, "codex-ok", "alice").is_err());

    // GlobalStop must block retry_seat, continue_with_quorum, and run.
    let mut stop = GlobalStop::open(&h.state).unwrap();
    stop.engage("alice", "maintenance").unwrap();
    assert!(councils.retry_seat(&c1.id, "agy-flaky", "alice").is_err());
    stop.disengage("alice", "resume").unwrap();

    let repaired = councils.retry_seat(&c1.id, "agy-flaky", "alice").unwrap();
    assert_eq!(repaired.status, CouncilStatus::Round1Complete);
    assert_eq!(repaired.prior_attempts.len(), 1);
    assert_eq!(repaired.prior_attempts[0].seat_id, "agy-flaky");

    // Tampering with Round 1 artifact on disk must fail closed before Round 2.
    let r1_art_path = repaired.round1_runs[0]
        .artifact
        .as_ref()
        .unwrap()
        .path
        .clone();
    let orig_bytes = fs::read(&r1_art_path).unwrap();
    fs::write(&r1_art_path, b"tampered").unwrap();
    assert!(councils.run(&c1.id, "alice").is_err());
    fs::write(&r1_art_path, orig_bytes).unwrap();

    let finished = councils.run(&c1.id, "alice").unwrap();
    assert_eq!(finished.status, CouncilStatus::Round2Complete);

    // 2. Test continue_with_quorum:
    // 2a. With only 1 succeeded Round 1 seat, Round 2 quorum continuation is refused.
    add_preset(
        &h,
        "grok-dirty",
        grok_backend("dirty-writer"),
        vec!["a.txt".into()],
    );
    let c2 = councils
        .create_planning(
            &wf.id,
            &["codex-ok".into(), "grok-dirty".into()],
            2,
            "alice",
        )
        .unwrap();
    let d2 = councils.approval_digest(&c2).unwrap();
    councils.approve(&c2.id, &d2, "alice").unwrap();
    let p2 = councils.run(&c2.id, "alice").unwrap();
    assert_eq!(p2.status, CouncilStatus::Round1Partial);
    assert!(councils.continue_with_quorum(&c2.id, "alice").is_err());

    // 2b. With 2 succeeded Round 1 seats out of 3, continue_with_quorum runs Round 2 across those 2.
    let c3 = councils
        .create_planning(
            &wf.id,
            &["codex-ok".into(), "grok-ok".into(), "grok-dirty".into()],
            2,
            "alice",
        )
        .unwrap();
    let d3 = councils.approval_digest(&c3).unwrap();
    councils.approve(&c3.id, &d3, "alice").unwrap();
    let p3 = councils.run(&c3.id, "alice").unwrap();
    assert_eq!(p3.status, CouncilStatus::Round1Partial);

    let q3 = councils.continue_with_quorum(&c3.id, "alice").unwrap();
    assert_eq!(q3.status, CouncilStatus::Round2Complete);
    assert_eq!(q3.round2_runs.len(), 2);
}

#[test]
fn busy_lease_leaves_council_approved_and_reconcile_recovers_interrupted_running() {
    let h = setup_harness();
    add_preset(
        &h,
        "codex-seat",
        codex_backend(&h, "gpt-5"),
        vec!["a.txt".into()],
    );
    add_preset(
        &h,
        "grok-seat",
        grok_backend("grok-code"),
        vec!["a.txt".into()],
    );
    {
        let presets = AgentPresets::open(&h.state).unwrap();
        presets
            .bind_agentlet(
                "codex-seat",
                "wf-impl",
                Definition {
                    schema_version: 1,
                    id: "implementer".into(),
                    version: 1,
                    purpose: "Impl".into(),
                    instructions: "Edit".into(),
                    capability: Capability::EditApprovedFiles,
                    completion_gate: false,
                    require_review_evidence: false,
                    error_grammars: Vec::new(),
                },
                "fixture",
            )
            .unwrap();
    }
    let mut workflows = Workflows::open(&h.state).unwrap();
    workflows
        .create_profile(
            "p".into(),
            builtin_router_config(&h.state),
            vec![("wf-impl".into(), "Impl".into())],
            2,
            15_000,
            "fixture".into(),
        )
        .unwrap();
    let wf = workflows
        .create("p", "Lease and reconcile".into(), "Pass".into())
        .unwrap();

    let mut councils = Councils::open(&h.state).unwrap();
    let council = councils
        .create_planning(
            &wf.id,
            &["codex-seat".into(), "grok-seat".into()],
            2,
            "alice",
        )
        .unwrap();
    let d = councils.approval_digest(&council).unwrap();
    councils.approve(&council.id, &d, "alice").unwrap();

    // Hold the repository lease via another owner so council.run() fails before mutating status.
    let identity = clatterforge::repository::Repository::inspect(&h.repo)
        .unwrap()
        .identity;
    let owner = clatterforge::process::current_identity().unwrap();
    let mut coord = Coordination::open(&h.state).unwrap();
    coord.acquire(&identity, "other-task", &owner).unwrap();
    assert!(councils.run(&council.id, "alice").is_err());
    let still_approved = councils.get(&council.id).unwrap();
    assert_eq!(
        still_approved.status,
        CouncilStatus::Approved,
        "busy lease must not leave council stuck in round1_running"
    );
    coord.release(&identity, "other-task").unwrap();

    // Simulate an interrupted running council (as if process crashed while holding lease):
    let conn = rusqlite::Connection::open(h.state.join("state.sqlite")).unwrap();
    let mut crashed = councils.get(&council.id).unwrap();
    crashed.status = CouncilStatus::Round1Running;
    crashed.revision += 1;
    conn.execute(
        "UPDATE agent_councils SET record=?2 WHERE id=?1",
        rusqlite::params![crashed.id, serde_json::to_string(&crashed).unwrap()],
    )
    .unwrap();
    drop(conn);

    // While council itself holds the lease, reconcile refuses until the lease is cleared.
    coord.acquire(&identity, &council.id, &owner).unwrap();
    assert!(councils.reconcile(&council.id, "alice").is_err());
    coord.release(&identity, &council.id).unwrap();

    let reconciled = councils.reconcile(&council.id, "alice").unwrap();
    assert_eq!(reconciled.status, CouncilStatus::Unknown);

    let closed = councils.close(&council.id, "alice").unwrap();
    assert_eq!(closed.status, CouncilStatus::Closed);
}

#[test]
fn promote_rejects_stale_assignment_and_16_cases_bypass_4k_objective_limit() {
    let h = setup_harness();
    add_preset(
        &h,
        "codex-many",
        codex_backend(&h, "many-cases"),
        vec!["a.txt".into()],
    );
    add_preset(
        &h,
        "grok-many",
        grok_backend("many-cases"),
        vec!["a.txt".into()],
    );

    let testgen_def = standard_testgen_definition();
    let impl_def = Definition {
        schema_version: 1,
        id: "implementer".into(),
        version: 1,
        purpose: "Implement a.txt".into(),
        instructions: "Edit a.txt cleanly".into(),
        capability: Capability::EditApprovedFiles,
        completion_gate: false,
        require_review_evidence: false,
        error_grammars: Vec::new(),
    };
    {
        let mut presets = AgentPresets::open(&h.state).unwrap();
        presets
            .create(
                "base-testgen",
                h.repo.clone(),
                codex_backend(&h, "gpt-5"),
                vec!["test_contract.txt".into()],
                vec!["contract.txt".into()],
                council_worker().to_path_buf(),
                vec!["--verify".into()],
                15_000,
                15_000,
                None,
                "fixture",
            )
            .unwrap();
        presets
            .bind_agentlet("base-testgen", "wf-testgen", testgen_def, "fixture")
            .unwrap();
        presets
            .bind_agentlet("codex-many", "wf-impl", impl_def, "fixture")
            .unwrap();
    }

    let mut workflows = Workflows::open(&h.state).unwrap();
    workflows
        .create_profile(
            "many-cases-profile".into(),
            builtin_router_config(&h.state),
            vec![
                ("wf-testgen".into(), "Write failing contract tests".into()),
                ("wf-impl".into(), "Implement a.txt".into()),
            ],
            3,
            15_000,
            "fixture".into(),
        )
        .unwrap();

    // Workflow 1: test stale-assignment rejection on promote().
    let wf_stale = workflows
        .create(
            "many-cases-profile",
            "Stale assignment check".into(),
            "Pass".into(),
        )
        .unwrap();
    let mut councils = Councils::open(&h.state).unwrap();
    let c_stale = councils
        .create_planning(
            &wf_stale.id,
            &["codex-many".into(), "grok-many".into()],
            1,
            "alice",
        )
        .unwrap();
    let d_stale = councils.approval_digest(&c_stale).unwrap();
    councils.approve(&c_stale.id, &d_stale, "alice").unwrap();
    councils.run(&c_stale.id, "alice").unwrap();
    workflows
        .import_plan(
            &wf_stale.id,
            wf_stale.revision,
            "manual override plan",
            "alice",
            "desktop_chat",
        )
        .unwrap();
    assert!(
        councils.promote(&c_stale.id, "alice").is_err(),
        "promote must reject a workflow whose assignment changed after council creation"
    );

    // Workflow 2: 16 large (~400B) falsification cases must flow through promote -> testgen
    // via agentlet::Input without hitting AgentSpec.objective's 4 KiB cap.
    let wf = workflows
        .create(
            "many-cases-profile",
            "Implement parser with 16 cases".into(),
            "Pass".into(),
        )
        .unwrap();
    let c_many = councils
        .create_planning(
            &wf.id,
            &["codex-many".into(), "grok-many".into()],
            2,
            "alice",
        )
        .unwrap();
    let d_many = councils.approval_digest(&c_many).unwrap();
    councils.approve(&c_many.id, &d_many, "alice").unwrap();
    let done_c = councils.run(&c_many.id, "alice").unwrap();
    assert_eq!(done_c.status, CouncilStatus::Round2Complete);
    assert_eq!(
        done_c.dossier.as_ref().unwrap().falsification_cases.len(),
        16
    );

    councils.promote(&c_many.id, "alice").unwrap();
    let wf_after = workflows.get(&wf.id).unwrap();
    let new_digest = wf_after.assignment.digest().unwrap();
    let approved_wf = workflows
        .approve(&wf.id, wf_after.revision, &new_digest, "alice")
        .unwrap();
    let ran_wf = workflows.run(&wf.id, approved_wf.revision).unwrap();
    assert_eq!(
        ran_wf.status,
        AgentStatus::AwaitingReview,
        "{:?}",
        ran_wf.error
    );
    assert_eq!(
        ran_wf.steps[0].result.as_ref().unwrap()["testgen_epoch_frozen"],
        true
    );
}

#[test]
fn zero_diff_guardrail_catches_ignored_files_and_commits_and_agy_drops_skip_permissions() {
    let h = setup_harness();
    add_preset(
        &h,
        "agy-clean",
        agy_backend("agy-model"),
        vec!["a.txt".into()],
    );
    add_preset(
        &h,
        "grok-ignored",
        grok_backend("ignored-writer"),
        vec!["a.txt".into()],
    );
    add_preset(
        &h,
        "codex-commit",
        codex_backend(&h, "commit-writer"),
        vec!["a.txt".into()],
    );
    {
        let presets = AgentPresets::open(&h.state).unwrap();
        presets
            .bind_agentlet(
                "agy-clean",
                "wf-impl",
                Definition {
                    schema_version: 1,
                    id: "implementer".into(),
                    version: 1,
                    purpose: "Impl".into(),
                    instructions: "Edit".into(),
                    capability: Capability::EditApprovedFiles,
                    completion_gate: false,
                    require_review_evidence: false,
                    error_grammars: Vec::new(),
                },
                "fixture",
            )
            .unwrap();
    }
    let mut workflows = Workflows::open(&h.state).unwrap();
    workflows
        .create_profile(
            "p".into(),
            builtin_router_config(&h.state),
            vec![("wf-impl".into(), "Impl".into())],
            2,
            15_000,
            "fixture".into(),
        )
        .unwrap();
    let wf = workflows
        .create(
            "p",
            "Check ignored and commit guardrails".into(),
            "Pass".into(),
        )
        .unwrap();

    let mut councils = Councils::open(&h.state).unwrap();
    let c = councils
        .create_planning(
            &wf.id,
            &[
                "agy-clean".into(),
                "grok-ignored".into(),
                "codex-commit".into(),
            ],
            1,
            "alice",
        )
        .unwrap();
    let d = councils.approval_digest(&c).unwrap();
    councils.approve(&c.id, &d, "alice").unwrap();
    let partial = councils.run(&c.id, "alice").unwrap();
    assert_eq!(partial.status, CouncilStatus::Round1Partial);

    let agy_run = partial
        .round1_runs
        .iter()
        .find(|r| r.seat_id == "agy-clean")
        .unwrap();
    assert_eq!(agy_run.status, "succeeded", "{:?}", agy_run.error);

    let ignored_run = partial
        .round1_runs
        .iter()
        .find(|r| r.seat_id == "grok-ignored")
        .unwrap();
    assert_eq!(ignored_run.status, "failed");
    assert!(!ignored_run.zero_diff_passed);

    let commit_run = partial
        .round1_runs
        .iter()
        .find(|r| r.seat_id == "codex-commit")
        .unwrap();
    assert_eq!(commit_run.status, "failed");
    assert!(!commit_run.zero_diff_passed);
    assert!(
        commit_run.error.as_deref().unwrap().contains("moved HEAD"),
        "expected HEAD check failure, got: {:?}",
        commit_run.error
    );
}

#[test]
fn local_ollama_stream_errors_and_missing_done_are_rejected_and_seat_ids_avoid_collisions() {
    let h = setup_harness();

    // Stream emits valid JSON content followed by an error frame without done=true.
    let error_ollama = MockOllama::new(vec![]);
    drop(error_ollama);
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let err_url = format!("http://{}", server.server_addr().to_ip().unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let handle = thread::spawn(move || {
        while !stopping.load(Ordering::SeqCst) {
            let Some(req) = server.recv_timeout(Duration::from_millis(10)).unwrap() else {
                continue;
            };
            let body = match req.url() {
                "/api/tags" => {
                    json!({"models":[{"name":"gemma4:fixture","digest":"a".repeat(64)}]})
                        .to_string()
                }
                "/api/chat" => {
                    let report = json!({
                        "schema_version": 1,
                        "summary": "Partial",
                        "assumptions_to_verify": [],
                        "proposed_steps_or_findings": [],
                        "risks": [],
                        "falsification_cases": []
                    })
                    .to_string();
                    format!(
                        "{}\n{}\n",
                        json!({"message":{"content":report},"done":false}),
                        json!({"error":"simulated stream abort"})
                    )
                }
                other => panic!("unexpected endpoint: {other}"),
            };
            let _ = req.respond(tiny_http::Response::from_string(body));
        }
    });

    let clatterforge_bin = Path::new(env!("CARGO_BIN_EXE_clatterforge"));
    let bad_local = AgentBackend::Local(
        LocalAgentPolicy::inspect(
            clatterforge_bin,
            err_url,
            "gemma4:fixture".into(),
            Some("a".repeat(64)),
        )
        .unwrap(),
    );

    // Also test non-colliding fallback seat_ids for ["seat-2", "team.blue"] in both orders.
    add_preset(
        &h,
        "seat-2",
        codex_backend(&h, "gpt-5"),
        vec!["a.txt".into()],
    );
    add_preset(&h, "team.blue", bad_local, vec!["a.txt".into()]);
    {
        let presets = AgentPresets::open(&h.state).unwrap();
        presets
            .bind_agentlet(
                "seat-2",
                "wf-impl",
                Definition {
                    schema_version: 1,
                    id: "implementer".into(),
                    version: 1,
                    purpose: "Impl".into(),
                    instructions: "Edit".into(),
                    capability: Capability::EditApprovedFiles,
                    completion_gate: false,
                    require_review_evidence: false,
                    error_grammars: Vec::new(),
                },
                "fixture",
            )
            .unwrap();
    }
    let mut workflows = Workflows::open(&h.state).unwrap();
    workflows
        .create_profile(
            "p".into(),
            builtin_router_config(&h.state),
            vec![("wf-impl".into(), "Impl".into())],
            2,
            15_000,
            "fixture".into(),
        )
        .unwrap();
    let wf = workflows
        .create("p", "Stream error & seat id test".into(), "Pass".into())
        .unwrap();

    let mut councils = Councils::open(&h.state).unwrap();
    let c_order_a = councils
        .create_planning(&wf.id, &["seat-2".into(), "team.blue".into()], 1, "alice")
        .unwrap();
    let ids_a: Vec<&str> = c_order_a.seats.iter().map(|s| s.seat_id.as_str()).collect();
    assert_eq!(ids_a, vec!["seat-2", "seat-1"]);

    let c_order_b = councils
        .create_planning(&wf.id, &["team.blue".into(), "seat-2".into()], 1, "alice")
        .unwrap();
    let ids_b: Vec<&str> = c_order_b.seats.iter().map(|s| s.seat_id.as_str()).collect();
    assert_eq!(ids_b, vec!["seat-1", "seat-2"]);

    let d = councils.approval_digest(&c_order_a).unwrap();
    councils.approve(&c_order_a.id, &d, "alice").unwrap();
    let res = councils.run(&c_order_a.id, "alice").unwrap();
    assert_eq!(res.status, CouncilStatus::Round1Partial);
    let local_run = res
        .round1_runs
        .iter()
        .find(|r| r.seat_id == "seat-1")
        .unwrap();
    assert_eq!(local_run.status, "failed");

    stop.store(true, Ordering::SeqCst);
    let _ = handle.join();
}
