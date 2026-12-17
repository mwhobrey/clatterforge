use clatterforge::{
    agent_preset::AgentPresets,
    agents::{AgentBackend, AgentStatus, Agents, CursorAgentPolicy, LocalAgentPolicy, ModelTier},
    board,
    codex::{CodexPolicy, Executable, PinnedCommand},
    context_alloc::{FileAllocationMode, TokenCountMethod},
    repository::git,
    task_graph::{DecomposeOutcome, HumanChecklistItem, TaskGraph, TaskNode},
    workflow::{Workflow, Workflows, builtin_router_config, plan_next_decision},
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

fn workflow_worker_exe() -> &'static Path {
    static FIXTURE: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    &FIXTURE
        .get_or_init(|| {
            let (dir, dir_root) = canonical_tempdir();
            let exe = dir_root.join("workflow_worker.exe");
            assert!(
                Command::new("rustc")
                    .args(["tests/fixtures/workflow_worker.rs", "-o"])
                    .arg(&exe)
                    .status()
                    .unwrap()
                    .success()
            );
            fs::write(dir_root.join("index.js"), b"//fixture").unwrap();
            (dir, exe)
        })
        .1
}

fn decomposer_codex_exe() -> &'static Path {
    static FIXTURE: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    &FIXTURE
        .get_or_init(|| {
            let (dir, dir_root) = canonical_tempdir();
            let exe = dir_root.join("fake_decomposer_codex.exe");
            assert!(
                Command::new("rustc")
                    .args(["tests/fixtures/task_graph_decomposer.rs", "-o"])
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
    chat_requests: Arc<Mutex<Vec<Value>>>,
    tokenize_requests: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl MockOllama {
    fn new(responses: Vec<String>, token_count_override: Option<usize>) -> Self {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let chat_requests = Arc::new(Mutex::new(Vec::new()));
        let tokenize_requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let chat_seen = Arc::clone(&chat_requests);
        let tok_seen = Arc::clone(&tokenize_requests);
        let stopping = Arc::clone(&stop);

        let thread = thread::spawn(move || {
            let mut idx = 0usize;
            while !stopping.load(Ordering::SeqCst) {
                let Some(mut req) = server.recv_timeout(Duration::from_millis(15)).unwrap() else {
                    continue;
                };
                let mut raw = String::new();
                let _ = req.as_reader().read_to_string(&mut raw);
                let body = match req.url() {
                    "/api/tags" => {
                        json!({"models":[{"name":"qwen2.5:7b","digest":"a".repeat(64)}]})
                            .to_string()
                    }
                    "/api/version" => json!({"version":"0.6.0"}).to_string(),
                    "/api/tokenize" => {
                        let parsed: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
                        tok_seen.lock().unwrap().push(parsed.clone());
                        let prompt = parsed["prompt"].as_str().unwrap_or("");
                        let count =
                            token_count_override.unwrap_or_else(|| (prompt.len() / 4).max(4));
                        json!({"tokens": vec![1u32; count]}).to_string()
                    }
                    "/api/chat" => {
                        let parsed: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
                        chat_seen.lock().unwrap().push(parsed);
                        let content = &responses[idx.min(responses.len() - 1)];
                        idx += 1;
                        format!(
                            "{}\n{}\n",
                            json!({"message":{"content":content},"done":false}),
                            json!({"message":{"content":""},"done":true})
                        )
                    }
                    other => panic!("unexpected mock Ollama endpoint {other}"),
                };
                let _ = req.respond(tiny_http::Response::from_string(body));
            }
        });

        Self {
            url,
            chat_requests,
            tokenize_requests,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for MockOllama {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn init_repo(root: &Path, files: &[(&str, &str)]) -> PathBuf {
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    for (rel, content) in files {
        let p = repo.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, content).unwrap();
    }
    fs::write(repo.join(".gitattributes"), "* text eol=lf\n").unwrap();
    git(&repo, &["init", "-b", "main"]).unwrap();
    git(&repo, &["config", "core.autocrlf", "false"]).unwrap();
    git(&repo, &["config", "user.name", "Test"]).unwrap();
    git(&repo, &["config", "user.email", "test@example.com"]).unwrap();
    git(&repo, &["add", "."]).unwrap();
    git(
        &repo,
        &["-c", "commit.gpgsign=false", "commit", "-m", "init"],
    )
    .unwrap();
    repo
}

#[test]
fn local_worker_uses_allocated_excerpt_manifest_and_records_ollama_tokenize_provenance() {
    let (_dir, root) = canonical_tempdir();
    let state = root.join("state");
    fs::create_dir_all(&state).unwrap();

    // Create a large reference file so 32k allocation excerpts it cleanly while editable stays full.
    let mut big_ref = String::new();
    for i in 0..3200 {
        big_ref.push_str(&format!("pub fn reference_helper_{i}() -> i32 {{ {i} }}\n"));
    }
    let repo = init_repo(
        &root,
        &[
            ("a.txt", "wrong-a"),
            ("b.txt", "wrong-b"),
            ("big_ref.rs", &big_ref),
            ("contract.txt", "a.txt must start with fixed-a"),
        ],
    );

    let worker_bin = PathBuf::from(env!("CARGO_BIN_EXE_clatterforge"));
    let verifier = workflow_worker_exe().to_path_buf();
    let local_answer = json!({
        "outcome": "completed",
        "summary": "Fixed a.txt and b.txt cleanly",
        "files": [
            {"path": "a.txt", "contents": "fixed-a"},
            {"path": "b.txt", "contents": "fixed-b"}
        ]
    })
    .to_string();
    let ollama = MockOllama::new(vec![local_answer], None);

    let mut presets = AgentPresets::open(&state).unwrap();
    let local_backend = AgentBackend::Local(
        LocalAgentPolicy::inspect(&worker_bin, ollama.url.clone(), "qwen2.5:7b".into(), None)
            .unwrap(),
    );
    presets
        .create(
            "local-32k",
            repo.clone(),
            local_backend,
            vec!["a.txt".into(), "b.txt".into()],
            vec!["contract.txt".into()],
            verifier.clone(),
            vec!["--verify".into()],
            60_000,
            10_000,
            None,
            "tester",
        )
        .unwrap();
    presets
        .set_window("local-32k", Some(32_768), Some(4_096))
        .unwrap();

    let mut wf = Workflows::open(&state).unwrap();
    wf.create_profile(
        "local-prof".into(),
        builtin_router_config(&state),
        vec![("local-32k".into(), "Local 32k implementer".into())],
        4,
        5_000,
        "tester".into(),
    )
    .unwrap();

    let created = wf
        .create(
            "local-prof",
            "Update a.txt and b.txt while consulting big_ref.rs".into(),
            "verifier exits 0".into(),
        )
        .unwrap();

    // Provide explicit single-node TaskGraph referencing big_ref.rs as read-only context.
    let graph = TaskGraph {
        schema_version: 1,
        nodes: vec![TaskNode {
            id: "node-main".into(),
            title: "Fix both files".into(),
            objective: "Update a.txt to fixed-a and b.txt to fixed-b using big_ref.rs".into(),
            acceptance: "verifier exits 0".into(),
            allowed_files: vec!["a.txt".into(), "b.txt".into()],
            context_files: vec!["big_ref.rs".into()],
            depends_on: vec![],
            worker: None,
            target_tier: None,
        }],
        human_review_checklist: vec![],
        summary: None,
    };
    let with_plan = wf
        .import_plan(
            &created.id,
            created.revision,
            &serde_json::to_string(&graph).unwrap(),
            "tester",
            "test_json",
        )
        .unwrap();
    let approved = wf
        .approve(
            &with_plan.id,
            with_plan.revision,
            &with_plan.assignment.digest().unwrap(),
            "tester",
        )
        .unwrap();
    let finished = wf.run(&approved.id, approved.revision).unwrap();
    assert_eq!(finished.status, AgentStatus::AwaitingReview, "{finished:?}");

    // Verify /api/tokenize was called and OllamaTokenize provenance recorded on the step!
    assert!(
        !ollama.tokenize_requests.lock().unwrap().is_empty(),
        "expected Ollama /api/tokenize calls"
    );
    let step = finished.steps.first().unwrap();
    assert_eq!(step.node_id.as_deref(), Some("node-main"));
    let alloc = step.context_allocation.as_ref().unwrap();
    assert_eq!(alloc.token_method, TokenCountMethod::OllamaTokenize);
    assert!(alloc.token_provenance.contains("/api/tokenize"));
    let big_alloc = alloc
        .read_only
        .iter()
        .find(|f| f.path == "big_ref.rs")
        .unwrap();
    assert!(
        matches!(big_alloc.mode, FileAllocationMode::Excerpted { .. }),
        "expected Excerpted mode on 32k window, got {:?}",
        big_alloc.mode
    );

    // Verify __local-agent-worker actually delivered [excerpted] text to /api/chat rather than [omitted:]!
    let chat_reqs = ollama.chat_requests.lock().unwrap();
    let user_msg = chat_reqs[0]["messages"][1]["content"].as_str().unwrap();
    let payload: Value = serde_json::from_str(user_msg).unwrap();
    let ro_big = payload["read_only_context"]["big_ref.rs"].as_str().unwrap();
    assert!(
        ro_big.starts_with("[excerpted]"),
        "expected excerpted context in local worker payload, got: {}",
        &ro_big[..ro_big.len().min(120)]
    );
    assert!(ro_big.contains("reference_helper_0"));
    assert!(ro_big.contains("reference_helper_3199"));
}

#[test]
fn editable_overflow_routes_up_tier_and_escalates_when_no_worker_fits() {
    let (_dir, root) = canonical_tempdir();
    let state = root.join("state");
    fs::create_dir_all(&state).unwrap();

    // ~24k tokens of editable source: overflows 16k small local worker, fits 128k larger worker!
    let large_src = "pub fn entry() -> usize { 42 }\n".repeat(3000);
    let repo = init_repo(
        &root,
        &[("src/big.rs", &large_src), ("contract.txt", "contract")],
    );

    let worker_bin = PathBuf::from(env!("CARGO_BIN_EXE_clatterforge"));
    let verifier = workflow_worker_exe().to_path_buf();
    let mut presets = AgentPresets::open(&state).unwrap();
    presets
        .create(
            "small-local",
            repo.clone(),
            AgentBackend::Local(
                LocalAgentPolicy::inspect(
                    &worker_bin,
                    "http://127.0.0.1:11434".into(),
                    "tiny:4b".into(),
                    None,
                )
                .unwrap(),
            ),
            vec!["src/big.rs".into()],
            vec!["contract.txt".into()],
            verifier.clone(),
            vec![],
            30_000,
            5_000,
            None,
            "tester",
        )
        .unwrap();
    presets
        .set_window("small-local", Some(16_384), Some(2_048))
        .unwrap();

    presets
        .create(
            "large-standard",
            repo.clone(),
            AgentBackend::Local(
                LocalAgentPolicy::inspect(
                    &worker_bin,
                    "http://127.0.0.1:11434".into(),
                    "gemma4:26b".into(),
                    None,
                )
                .unwrap(),
            ),
            vec!["src/big.rs".into()],
            vec!["contract.txt".into()],
            verifier.clone(),
            vec![],
            30_000,
            5_000,
            None,
            "tester",
        )
        .unwrap();
    presets
        .set_routing_policy(
            "large-standard",
            Some(ModelTier::Standard),
            vec!["gemma4:26b".into()],
        )
        .unwrap();
    presets
        .set_window("large-standard", Some(131_072), Some(4_096))
        .unwrap();

    let mut workflows = Workflows::open(&state).unwrap();
    // Boilerplate objective normally picks small-local, but context overflow MUST escalate to large-standard.
    workflows
        .create_profile(
            "fit-prof".into(),
            builtin_router_config(&state),
            vec![
                ("small-local".into(), "Small local".into()),
                ("large-standard".into(), "Large 128k worker".into()),
            ],
            4,
            5_000,
            "tester".into(),
        )
        .unwrap();
    let wf = workflows
        .create(
            "fit-prof",
            "Add boilerplate docstring comment in src/big.rs".into(),
            "tests pass".into(),
        )
        .unwrap();
    let running_wf = Workflow {
        status: AgentStatus::Running,
        ..wf
    };
    match plan_next_decision(&running_wf) {
        clatterforge::workflow::Decision::Dispatch {
            worker, rationale, ..
        } => {
            assert_eq!(worker, "large-standard");
            assert!(
                rationale.contains("context-window escalation"),
                "{rationale}"
            );
        }
        other => panic!("expected escalated Dispatch to large-standard, got {other:?}"),
    }

    // If ONLY small-local is in the profile, planner MUST escalate instead of dispatching to fail!
    workflows
        .create_profile(
            "only-small".into(),
            builtin_router_config(&state),
            vec![("small-local".into(), "Small local".into())],
            4,
            5_000,
            "tester".into(),
        )
        .unwrap();
    let small_wf = workflows
        .create(
            "only-small",
            "Add boilerplate docstring comment in src/big.rs".into(),
            "tests pass".into(),
        )
        .unwrap();
    let running_small = Workflow {
        status: AgentStatus::Running,
        ..small_wf
    };
    match plan_next_decision(&running_small) {
        clatterforge::workflow::Decision::Escalate { reason } => {
            assert!(reason.contains("Context allocation failed"), "{reason}");
            assert!(reason.contains("src/big.rs"), "{reason}");
        }
        other => panic!("expected Escalate on unresolvable overflow, got {other:?}"),
    }
}

#[test]
fn supervised_decomposer_repairs_invalid_graph_and_binds_to_workflow_and_rejects_dirty_worktree() {
    let (_dir, root) = canonical_tempdir();
    let state = root.join("state");
    fs::create_dir_all(&state).unwrap();
    let repo = init_repo(
        &root,
        &[
            ("a.txt", "wrong-a"),
            ("b.txt", "wrong-b"),
            ("contract.txt", "Both must be fixed."),
        ],
    );

    // Attempt 1: cyclic + unverifiable screenshot acceptance.
    let invalid_graph = json!({
        "schema_version": 1,
        "summary": "broken",
        "nodes": [
            {
                "id": "step-a",
                "title": "Fix a",
                "objective": "Fix a.txt",
                "acceptance": "Take a screenshot at phone width",
                "allowed_files": ["a.txt"],
                "depends_on": ["step-b"]
            },
            {
                "id": "step-b",
                "title": "Fix b",
                "objective": "Fix b.txt",
                "acceptance": "verifier exits 0",
                "allowed_files": ["b.txt"],
                "depends_on": ["step-a"]
            }
        ]
    })
    .to_string();
    // Attempt 2: repaired valid DAG + human checklist item!
    let valid_graph = json!({
        "schema_version": 1,
        "summary": "Fix a then b",
        "nodes": [
            {
                "id": "step-b",
                "title": "Fix b",
                "objective": "STAGE_SCOPED_WORK Fix b.txt after a.txt",
                "acceptance": "verifier exits 0",
                "allowed_files": ["b.txt"],
                "context_files": ["a.txt"],
                "depends_on": ["step-a"]
            },
            {
                "id": "step-a",
                "title": "Fix a",
                "objective": "STAGE_SCOPED_WORK Fix a.txt",
                "acceptance": "verifier exits 0",
                "allowed_files": ["a.txt"],
                "depends_on": []
            }
        ],
        "human_review_checklist": [
            {"label": "Check phone-width mobile layout visually", "category": "visual"}
        ]
    })
    .to_string();

    let ollama = MockOllama::new(vec![invalid_graph, valid_graph], None);
    let worker_bin = PathBuf::from(env!("CARGO_BIN_EXE_clatterforge"));
    let verifier = workflow_worker_exe().to_path_buf();

    let mut presets = AgentPresets::open(&state).unwrap();
    presets
        .create(
            "decomposer-local",
            repo.clone(),
            AgentBackend::Local(
                LocalAgentPolicy::inspect(
                    &worker_bin,
                    ollama.url.clone(),
                    "qwen2.5:7b".into(),
                    None,
                )
                .unwrap(),
            ),
            vec!["a.txt".into(), "b.txt".into()],
            vec!["contract.txt".into()],
            verifier.clone(),
            vec!["--verify".into()],
            60_000,
            10_000,
            None,
            "tester",
        )
        .unwrap();

    let mut wf_store = Workflows::open(&state).unwrap();
    wf_store
        .create_profile(
            "dec-prof".into(),
            builtin_router_config(&state),
            vec![("decomposer-local".into(), "Implement a and b".into())],
            4,
            5_000,
            "tester".into(),
        )
        .unwrap();

    let initial = wf_store
        .create(
            "dec-prof",
            "Update a.txt and b.txt and take a screenshot".into(),
            "verifier exits 0".into(),
        )
        .unwrap();
    let initial_digest = initial.assignment.digest().unwrap();

    let (updated, outcome) = wf_store
        .decompose(&initial.id, initial.revision, "decomposer-local", 3, "Mike")
        .unwrap();

    assert_eq!(updated.revision, initial.revision + 1);
    assert_ne!(updated.assignment.digest().unwrap(), initial_digest);
    assert_eq!(updated.assignment.human_review_checklist.len(), 1);
    assert!(
        updated.assignment.human_review_checklist[0]
            .label
            .contains("phone-width")
    );

    match outcome {
        DecomposeOutcome::Validated {
            report, attempts, ..
        } => {
            assert_eq!(attempts.len(), 2);
            assert_eq!(report.topological_order, vec!["step-a", "step-b"]);
            // Verify attempt 1 artifact exists with exact SHA-256 hash.
            let bytes = fs::read(&attempts[0].artifact.path).unwrap();
            assert_eq!(clatterforge::digest(&bytes), attempts[0].artifact.hash);
        }
        other => panic!("expected Validated after repair attempt, got {other:?}"),
    }

    // Attempt 2 prompt received Attempt 1 host validation feedback!
    let chats = ollama.chat_requests.lock().unwrap();
    assert_eq!(chats.len(), 2);
    let second_prompt = chats[1]["messages"][1]["content"].as_str().unwrap();
    assert!(
        second_prompt.contains("unverifiable_acceptance"),
        "{second_prompt}"
    );
    assert!(
        second_prompt.contains("dependency_cycle"),
        "{second_prompt}"
    );

    // Read-only invariant: dirty decomposer worktree must fail closed without mutating workflow.
    let codex_home = root.join("codex-home");
    fs::create_dir_all(&codex_home).unwrap();
    presets
        .create(
            "tampering-codex",
            repo.clone(),
            AgentBackend::Codex(
                CodexPolicy::inspect(
                    decomposer_codex_exe(),
                    &codex_home,
                    "gpt-5".into(),
                    PinnedCommand {
                        executable: Executable::new(&verifier).unwrap(),
                        args: vec![],
                    },
                )
                .unwrap(),
            ),
            vec!["a.txt".into()],
            vec!["contract.txt".into()],
            verifier,
            vec!["--verify".into()],
            60_000,
            10_000,
            None,
            "tester",
        )
        .unwrap();
    let dirty_wf = wf_store
        .create(
            "dec-prof",
            "TAMPER_WORKTREE update a.txt".into(),
            "verifier exits 0".into(),
        )
        .unwrap();
    let err = wf_store
        .decompose(
            &dirty_wf.id,
            dirty_wf.revision,
            "tampering-codex",
            2,
            "Mike",
        )
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("read-only invariant"),
        "expected read-only guard failure, got: {err:#}"
    );
    let reloaded = wf_store.get(&dirty_wf.id).unwrap();
    assert!(reloaded.assignment.operator_plan.is_none());
}

#[test]
fn dag_workflow_executes_topologically_with_narrowed_scopes_and_checklist_isolation() {
    let (_dir, root) = canonical_tempdir();
    let state = root.join("state");
    fs::create_dir_all(&state).unwrap();
    let repo = init_repo(
        &root,
        &[
            ("a.txt", "wrong-a"),
            ("b.txt", "wrong-b"),
            ("contract.txt", "Both must be fixed."),
        ],
    );

    let worker = workflow_worker_exe().to_path_buf();
    let index_js = worker.parent().unwrap().join("index.js");
    let mut presets = AgentPresets::open(&state).unwrap();
    presets
        .create(
            "cursor-wide",
            repo.clone(),
            AgentBackend::CursorAgent(
                CursorAgentPolicy::inspect(&worker, &index_js, "composer-2.5".into()).unwrap(),
            ),
            vec!["a.txt".into(), "b.txt".into()],
            vec!["contract.txt".into()],
            worker.clone(),
            vec!["--verify".into()],
            60_000,
            10_000,
            None,
            "tester",
        )
        .unwrap();

    let mut wf_store = Workflows::open(&state).unwrap();
    wf_store
        .create_profile(
            "dag-prof".into(),
            builtin_router_config(&state),
            vec![("cursor-wide".into(), "Implement scoped files".into())],
            4,
            5_000,
            "tester".into(),
        )
        .unwrap();

    // Verify plain non-graph workflow digest stays identical to pre-checklist defaults!
    let plain_wf = wf_store
        .create(
            "dag-prof",
            "STAGE_SCOPED_WORK".into(),
            "verifier exits 0".into(),
        )
        .unwrap();
    assert!(plain_wf.assignment.human_review_checklist.is_empty());

    // Create workflow with operator --human-check item + acceptance warning check.
    let dag_wf = wf_store
        .create_with_options(
            "dag-prof",
            "Split work into a then b".into(),
            "verifier exits 0".into(),
            None,
            Default::default(),
            vec![HumanChecklistItem {
                label: "MANUAL_HUMAN_ONLY_CHECK".into(),
                category: Some("visual".into()),
                source: Some("operator".into()),
            }],
        )
        .unwrap();

    // Invalid JSON TaskGraph must be rejected cleanly by import_plan.
    let bad_json = json!({
        "schema_version": 1,
        "nodes": [{
            "id": "bad",
            "title": "Bad",
            "objective": "Bad",
            "acceptance": "Take a screenshot",
            "allowed_files": ["contract.txt"]
        }]
    })
    .to_string();
    assert!(
        wf_store
            .import_plan(&dag_wf.id, dag_wf.revision, &bad_json, "Mike", "cli")
            .is_err()
    );

    // Replacing a graph plan removes the prior graph's checklist items while preserving operator items.
    let stale_json = json!({
        "schema_version": 1,
        "summary": "Initial split with graph checklist",
        "nodes": [{
            "id": "node-a",
            "title": "Implement a",
            "objective": "STAGE_SCOPED_WORK Fix a.txt",
            "acceptance": "a.txt updated cleanly",
            "allowed_files": ["a.txt"]
        }],
        "human_review_checklist": [
            {"label": "STALE_GRAPH_ONLY_CHECK", "category": "visual", "source": "decomposer"}
        ]
    })
    .to_string();
    let with_stale = wf_store
        .import_plan(&dag_wf.id, dag_wf.revision, &stale_json, "Mike", "cli")
        .unwrap();
    assert!(
        with_stale
            .assignment
            .human_review_checklist
            .iter()
            .any(|c| c.label == "STALE_GRAPH_ONLY_CHECK")
    );

    // Valid JSON TaskGraph declared b-then-a with depends_on=["node-a"].
    let valid_json = json!({
        "schema_version": 1,
        "summary": "Ordered build",
        "nodes": [
            {
                "id": "node-b",
                "title": "Implement b",
                "objective": "STAGE_SCOPED_WORK Fix b.txt",
                "acceptance": "b.txt updated cleanly",
                "allowed_files": ["b.txt"],
                "context_files": ["a.txt"],
                "depends_on": ["node-a"]
            },
            {
                "id": "node-a",
                "title": "Implement a",
                "objective": "STAGE_SCOPED_WORK Fix a.txt",
                "acceptance": "a.txt updated cleanly",
                "allowed_files": ["a.txt"],
                "depends_on": []
            }
        ]
    })
    .to_string();
    let imported = wf_store
        .import_plan(
            &with_stale.id,
            with_stale.revision,
            &valid_json,
            "Mike",
            "cli",
        )
        .unwrap();
    assert!(
        imported
            .assignment
            .human_review_checklist
            .iter()
            .any(|c| c.label == "MANUAL_HUMAN_ONLY_CHECK")
    );
    assert!(
        !imported
            .assignment
            .human_review_checklist
            .iter()
            .any(|c| c.label == "STALE_GRAPH_ONLY_CHECK")
    );
    let approved = wf_store
        .approve(
            &imported.id,
            imported.revision,
            &imported.assignment.digest().unwrap(),
            "Mike",
        )
        .unwrap();

    let completed = wf_store.run(&approved.id, approved.revision).unwrap();
    assert_eq!(
        completed.status,
        AgentStatus::AwaitingReview,
        "{completed:?}"
    );
    assert_eq!(completed.steps.len(), 2);
    assert_eq!(completed.steps[0].node_id.as_deref(), Some("node-a"));
    assert_eq!(completed.steps[1].node_id.as_deref(), Some("node-b"));
    assert!(
        completed
            .steps
            .iter()
            .all(|s| s.context_allocation.is_some())
    );

    // Verify narrowed child scopes + human checklist isolation!
    let agents = Agents::open(&state).unwrap();
    let child_a = agents.task(&completed.steps[0].task_id).unwrap();
    let child_b = agents.task(&completed.steps[1].task_id).unwrap();
    assert_eq!(child_a.assignment.spec.allowed_files, vec!["a.txt"]);
    assert_eq!(child_b.assignment.spec.allowed_files, vec!["b.txt"]);
    assert!(
        !child_a
            .assignment
            .spec
            .acceptance
            .contains("MANUAL_HUMAN_ONLY_CHECK")
    );
    assert!(
        !child_b
            .assignment
            .spec
            .acceptance
            .contains("MANUAL_HUMAN_ONLY_CHECK")
    );
    assert!(
        !child_a
            .assignment
            .spec
            .objective
            .contains("MANUAL_HUMAN_ONLY_CHECK")
    );
    assert!(
        !child_b
            .assignment
            .spec
            .objective
            .contains("MANUAL_HUMAN_ONLY_CHECK")
    );

    // Verify Workflows::detail & board::render_detail display graph, checklist, and stage context.
    let detail = wf_store.detail(&completed.id, None).unwrap();
    let rendered = board::render_detail(&detail);
    assert!(rendered.contains("task graph (2 node(s)):"), "{rendered}");
    assert!(rendered.contains("[completed] node-a"), "{rendered}");
    assert!(rendered.contains("[completed] node-b"), "{rendered}");
    assert!(rendered.contains("human review checklist:"), "{rendered}");
    assert!(rendered.contains("MANUAL_HUMAN_ONLY_CHECK"), "{rendered}");
    assert!(rendered.contains("stage context:"), "{rendered}");
    assert!(rendered.contains("node=node-a"), "{rendered}");

    // Also confirm plain Markdown import still works cleanly without TaskGraph.
    let md_wf = wf_store
        .import_plan(
            &plain_wf.id,
            plain_wf.revision,
            "# Plain Markdown Plan\n1. Fix files.",
            "Mike",
            "desktop_chat",
        )
        .unwrap();
    assert!(md_wf.assignment.operator_plan.unwrap().task_graph.is_none());

    // Non-graph Assignment serialization omits empty human_review_checklist so existing digests match.
    let serialized = serde_json::to_string(&plain_wf.assignment).unwrap();
    assert!(!serialized.contains("human_review_checklist"));
}

#[test]
fn cli_supports_preset_window_new_human_check_and_task_plan_decompose() {
    let (_dir, root) = canonical_tempdir();
    let state = root.join("state");
    fs::create_dir_all(&state).unwrap();
    let repo = init_repo(
        &root,
        &[
            ("a.txt", "wrong-a"),
            ("b.txt", "wrong-b"),
            ("contract.txt", "Both must be fixed."),
        ],
    );

    let bin = env!("CARGO_BIN_EXE_clatterforge");
    let verifier = workflow_worker_exe().to_path_buf();
    let valid_graph = json!({
        "schema_version": 1,
        "summary": "CLI split",
        "nodes": [
            {
                "id": "n-a",
                "title": "Fix a",
                "objective": "Fix a.txt",
                "acceptance": "verifier exits 0",
                "allowed_files": ["a.txt"],
                "depends_on": []
            }
        ],
        "human_review_checklist": [
            {"label": "CLI_CHECKLIST_ITEM", "category": "visual"}
        ]
    })
    .to_string();
    let ollama = MockOllama::new(vec![valid_graph], None);

    let run_cli = |args: &[&str]| {
        Command::new(bin)
            .args([
                "--state",
                state.to_str().unwrap(),
                "--local",
                "--by",
                "Mike",
            ])
            .args(args)
            .output()
            .unwrap()
    };

    // 1. Create a local preset, then set window limits via `preset routing --context-limit --output-limit`.
    let out = run_cli(&[
        "preset",
        "create",
        "--name",
        "dec-cli",
        "--repository",
        repo.to_str().unwrap(),
        "--model",
        "qwen2.5:7b",
        "--local-executable",
        bin,
        "--local-endpoint",
        &ollama.url,
        "--allowed-files",
        "a.txt,b.txt",
        "--verification-files",
        "contract.txt",
        "--verify-executable",
        verifier.to_str().unwrap(),
        "--verify-args=--verify",
    ]);
    assert!(
        out.status.success(),
        "preset create failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = run_cli(&[
        "preset",
        "routing",
        "dec-cli",
        "--context-limit",
        "65536",
        "--output-limit",
        "4096",
        "--json",
    ]);
    assert!(
        out.status.success(),
        "preset routing failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let preset_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(preset_json["context_limit"], 65536);
    assert_eq!(preset_json["output_limit"], 4096);

    // 2. Register a profile directly and create workflow via `clforge new --human-check` with an
    //    unverifiable acceptance phrase to confirm warning on stderr and checklist persistence.
    let wf_store = Workflows::open(&state).unwrap();
    wf_store
        .create_profile(
            "cli-prof".into(),
            builtin_router_config(&state),
            vec![("dec-cli".into(), "Implement a and b".into())],
            4,
            5_000,
            "Mike".into(),
        )
        .unwrap();

    let out = Command::new(bin)
        .current_dir(&repo)
        .args([
            "--state",
            state.to_str().unwrap(),
            "--local",
            "--by",
            "Mike",
            "new",
            "Audit and fix a.txt",
            "--accept",
            "Take a screenshot at phone width",
            "--profile",
            "cli-prof",
            "--human-check",
            "Verify footer alignment manually",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "clforge new failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Warning:"),
        "expected #87 acceptance warning on stderr: {stderr}"
    );

    let boards = wf_store.list().unwrap();
    assert_eq!(boards.len(), 1);
    let wf_id = &boards[0].id;

    // 3. Run `task plan decompose` via CLI binary.
    let out = run_cli(&[
        "task",
        "plan",
        "decompose",
        wf_id,
        "--preset",
        "dec-cli",
        "--json",
    ]);
    assert!(
        out.status.success(),
        "task plan decompose failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dec_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(dec_json["outcome"]["outcome"], "validated");
    let checklist = dec_json["workflow"]["assignment"]["human_review_checklist"]
        .as_array()
        .unwrap();
    assert!(
        checklist
            .iter()
            .any(|c| c["label"] == "Verify footer alignment manually")
    );
    assert!(checklist.iter().any(|c| c["label"] == "CLI_CHECKLIST_ITEM"));
}

#[test]
fn inference_profile_executes_approved_task_graph_deterministically() {
    use clatterforge::inference::{
        config::{Config, EndpointAccess, Target},
        types::{Capabilities, ProviderKind},
    };

    let (_dir, root) = canonical_tempdir();
    let state = root.join("state");
    fs::create_dir_all(&state).unwrap();
    let repo = init_repo(
        &root,
        &[
            ("a.txt", "wrong-a"),
            ("b.txt", "wrong-b"),
            ("contract.txt", "Both must be fixed."),
        ],
    );

    let worker = workflow_worker_exe().to_path_buf();
    let index_js = worker.parent().unwrap().join("index.js");
    let mut presets = AgentPresets::open(&state).unwrap();
    presets
        .create(
            "cursor-wide",
            repo.clone(),
            AgentBackend::CursorAgent(
                CursorAgentPolicy::inspect(&worker, &index_js, "composer-2.5".into()).unwrap(),
            ),
            vec!["a.txt".into(), "b.txt".into()],
            vec!["contract.txt".into()],
            worker.clone(),
            vec!["--verify".into()],
            60_000,
            10_000,
            None,
            "tester",
        )
        .unwrap();

    // Non-builtin Ollama planner config; MockOllama should receive zero /api/chat planner calls
    // once an approved TaskGraph is bound to the workflow.
    let ollama = MockOllama::new(vec!["UNEXPECTED_PLANNER_CALL".into()], None);
    let ollama_config = Config {
        schema_version: 1,
        default_target: "planner".into(),
        hardware_id: "fixture".into(),
        admission_db: state.join("admission.sqlite"),
        max_active_per_resource: 1,
        registry_max_age_ms: 60_000,
        fallback_before_dispatch: false,
        targets: vec![Target {
            id: "planner".into(),
            provider: ProviderKind::Ollama,
            endpoint: ollama.url.clone(),
            endpoint_access: EndpointAccess::Loopback,
            model: "gemma4:fixture".into(),
            expected_artifact_digest: Some("a".repeat(64)),
            context_limit: 32_768,
            output_limit: 4_096,
            capabilities: Capabilities {
                streaming: true,
                reasoning_control: true,
                ..Default::default()
            },
            capability_source: "fixture".into(),
            priority: 0,
            resource_id: "fixture-gpu".into(),
            extensions: None,
            api_pricing: None,
        }],
    };

    let mut wf_store = Workflows::open(&state).unwrap();
    wf_store
        .create_profile(
            "ollama-dag-prof".into(),
            ollama_config,
            vec![("cursor-wide".into(), "Implement scoped files".into())],
            4,
            5_000,
            "tester".into(),
        )
        .unwrap();

    let wf = wf_store
        .create(
            "ollama-dag-prof",
            "Split work into a then b".into(),
            "verifier exits 0".into(),
        )
        .unwrap();
    let valid_json = json!({
        "schema_version": 1,
        "summary": "Ordered build on inference profile",
        "nodes": [
            {
                "id": "node-b",
                "title": "Implement b",
                "objective": "STAGE_SCOPED_WORK Fix b.txt",
                "acceptance": "b.txt updated cleanly",
                "allowed_files": ["b.txt"],
                "context_files": ["a.txt"],
                "depends_on": ["node-a"]
            },
            {
                "id": "node-a",
                "title": "Implement a",
                "objective": "STAGE_SCOPED_WORK Fix a.txt",
                "acceptance": "a.txt updated cleanly",
                "allowed_files": ["a.txt"],
                "depends_on": []
            }
        ]
    })
    .to_string();
    let imported = wf_store
        .import_plan(&wf.id, wf.revision, &valid_json, "Mike", "cli")
        .unwrap();
    let approved = wf_store
        .approve(
            &imported.id,
            imported.revision,
            &imported.assignment.digest().unwrap(),
            "Mike",
        )
        .unwrap();

    let completed = wf_store.run(&approved.id, approved.revision).unwrap();
    assert_eq!(
        completed.status,
        AgentStatus::AwaitingReview,
        "{completed:?}"
    );
    assert!(
        ollama.chat_requests.lock().unwrap().is_empty(),
        "approved TaskGraph should drive deterministic host routing without calling the Ollama planner"
    );
    assert!(
        completed
            .decisions
            .iter()
            .all(|d| d.job_id.starts_with("task-graph-step-")),
        "expected task-graph-step-* decision job ids, got: {:?}",
        completed.decisions
    );
    assert_eq!(completed.steps.len(), 2);
    assert_eq!(completed.steps[0].node_id.as_deref(), Some("node-a"));
    assert_eq!(completed.steps[1].node_id.as_deref(), Some("node-b"));

    let agents = Agents::open(&state).unwrap();
    let child_a = agents.task(&completed.steps[0].task_id).unwrap();
    let child_b = agents.task(&completed.steps[1].task_id).unwrap();
    assert_eq!(child_a.assignment.spec.allowed_files, vec!["a.txt"]);
    assert_eq!(child_b.assignment.spec.allowed_files, vec!["b.txt"]);
}
