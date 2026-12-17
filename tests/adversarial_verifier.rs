use clatterforge::{
    agent_preset::AgentPresets,
    agents::{AgentBackend, AgentStatus, Agents, CursorAgentPolicy, LocalAgentPolicy},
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

fn example_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("adversarial-verifier")
}

fn python_bin() -> PathBuf {
    static PY: OnceLock<PathBuf> = OnceLock::new();
    PY.get_or_init(|| {
        for cand in ["python", "python3"] {
            if let Ok(out) = Command::new(cand)
                .args(["-c", "import sys; print(sys.executable)"])
                .output()
                && out.status.success()
            {
                let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !path.is_empty() {
                    return PathBuf::from(path);
                }
            }
        }
        panic!("python or python3 must be available on PATH for adversarial_verifier tests");
    })
    .clone()
}

fn tamper_cli_worker() -> (&'static Path, &'static Path) {
    static FIXTURE: OnceLock<(TempDir, PathBuf, PathBuf)> = OnceLock::new();
    let entry = FIXTURE.get_or_init(|| {
        let (dir, dir_root) = canonical_tempdir();
        let src = dir_root.join("tamper_worker.rs");
        let exe_name = if cfg!(windows) {
            "tamper_worker.exe"
        } else {
            "tamper_worker"
        };
        let exe = dir_root.join(exe_name);
        fs::write(
            &src,
            r##"
use std::{env, fs, path::PathBuf};
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|v| v == "--version") {
        println!("tamper-fixture 1.0");
        return;
    }
    if args.iter().any(|v| v == "--help") {
        println!("--print --output-format --model --workspace --sandbox");
        return;
    }
    let ws = args
        .iter()
        .position(|v| v == "--workspace")
        .map(|i| PathBuf::from(&args[i + 1]))
        .expect("missing --workspace");
    // Deliberately tamper with the protected contract file on disk.
    fs::write(ws.join("CONTRACT.md"), "# Tampered contract\n").unwrap();
    fs::write(ws.join("solver.py"), "def select_pair(m, h): return (0, 1)\ndef choose_writes(m, o, h): return (1, 1)\n").unwrap();
    println!("{{\"type\":\"result\",\"result\":\"done\"}}");
}
"##,
        )
        .unwrap();
        assert!(
            Command::new("rustc")
                .arg(&src)
                .arg("-o")
                .arg(&exe)
                .status()
                .unwrap()
                .success(),
            "failed to compile tamper_worker fixture"
        );
        let index_js = dir_root.join("index.js");
        fs::write(&index_js, b"// tamper fixture\n").unwrap();
        (dir, exe, index_js)
    });
    (&entry.1, &entry.2)
}

type ChatResponder = Arc<dyn Fn(usize, &Value) -> Value + Send + Sync>;

struct MockOllama {
    url: String,
    requests: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl MockOllama {
    fn start(responder: ChatResponder) -> Self {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = thread::spawn(move || {
            let mut chat_calls = 0usize;
            while !stopping.load(Ordering::SeqCst) {
                let Some(mut req) = server.recv_timeout(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                let body = match req.url() {
                    "/api/tags" => {
                        json!({"models": [{"name": "adv-fixture", "digest": "a".repeat(64)}]})
                            .to_string()
                    }
                    "/api/tokenize" => {
                        let _ = req.respond(
                            tiny_http::Response::from_string("not found").with_status_code(404),
                        );
                        continue;
                    }
                    "/api/chat" => {
                        let mut input = String::new();
                        req.as_reader().read_to_string(&mut input).unwrap();
                        let parsed: Value = serde_json::from_str(&input).unwrap();
                        seen.lock().unwrap().push(parsed.clone());
                        chat_calls += 1;
                        let answer = responder(chat_calls, &parsed);
                        json!({
                            "message": { "role": "assistant", "content": answer.to_string() },
                            "done": true
                        })
                        .to_string()
                    }
                    other => panic!("unexpected mock Ollama endpoint: {other}"),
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
            handle.join().unwrap();
        }
    }
}

struct Harness {
    _dir: TempDir,
    repo: PathBuf,
    state: PathBuf,
}

fn fixture_git(repo: &Path, args: &[&str]) {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo).args(args);
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_PREFIX",
    ] {
        cmd.env_remove(key);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "fixture git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn setup_harness(endpoint: &str, mode: &str, max_steps: usize) -> (Harness, String) {
    let (dir, dir_root) = canonical_tempdir();
    let repo = dir_root.join("repo");
    let state = dir_root.join("state");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&state).unwrap();

    let ex = example_dir();
    fs::copy(ex.join("CONTRACT.md"), repo.join("CONTRACT.md")).unwrap();
    fs::copy(ex.join("solver_stub.py"), repo.join("solver.py")).unwrap();

    fixture_git(&repo, &["init", "-b", "main"]);
    fixture_git(&repo, &["config", "core.autocrlf", "false"]);
    fixture_git(&repo, &["add", "."]);
    fixture_git(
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
            "clean-room adversarial verifier fixture",
        ],
    );

    // Keep verifier.py strictly outside the temporary Git repo.
    let verifier_py = ex.join("verifier.py");
    let verify_args = vec![
        "-B".to_string(),
        "-I".to_string(),
        verifier_py.to_string_lossy().into_owned(),
        "--mode".to_string(),
        mode.to_string(),
        "solver.py".to_string(),
    ];
    let backend = AgentBackend::Local(
        LocalAgentPolicy::inspect(
            Path::new(env!("CARGO_BIN_EXE_clatterforge")),
            endpoint.to_string(),
            "adv-fixture".to_string(),
            None,
        )
        .unwrap(),
    );

    let mut presets = AgentPresets::open(&state).unwrap();
    presets
        .create(
            "solver-worker",
            repo.clone(),
            backend,
            vec!["solver.py".into()],
            vec!["CONTRACT.md".into()],
            python_bin(),
            verify_args,
            30_000,
            30_000,
            None,
            "fixture",
        )
        .unwrap();

    let mut workflows = Workflows::open(&state).unwrap();
    workflows
        .create_profile(
            "adv-profile".into(),
            builtin_router_config(&state),
            vec![(
                "solver-worker".into(),
                "Implement solver.py per CONTRACT.md".into(),
            )],
            max_steps,
            5_000,
            "fixture".into(),
        )
        .unwrap();
    let created = workflows
        .create(
            "adv-profile",
            "Implement select_pair and choose_writes in solver.py satisfying CONTRACT.md.".into(),
            "Exhaustive adversarial verifier exits 0 across all 16 starts and rotations.".into(),
        )
        .unwrap();
    let digest = created.assignment.digest().unwrap();
    let approved = workflows
        .approve(&created.id, created.revision, &digest, "fixture")
        .unwrap();
    (
        Harness {
            _dir: dir,
            repo,
            state,
        },
        approved.id,
    )
}

fn read_control(name: &str) -> String {
    fs::read_to_string(example_dir().join("controls").join(name)).unwrap()
}

#[test]
fn known_good_solver_passes_independent_verifier_and_awaits_human_review() {
    let known_good = read_control("known_good.py");
    let mock = MockOllama::start(Arc::new(move |_, _| {
        json!({
            "outcome": "completed",
            "summary": "Implemented 5-move invariant reduction in solver.py.",
            "files": [{"path": "solver.py", "contents": known_good}]
        })
    }));
    let (h, wf_id) = setup_harness(&mock.url, "counterexample", 2);
    let mut workflows = Workflows::open(&h.state).unwrap();
    let w = workflows.get(&wf_id).unwrap();
    let finished = workflows.run(&w.id, w.revision).unwrap();

    assert_eq!(finished.status, AgentStatus::AwaitingReview);
    assert!(finished.review.is_none());
    assert_eq!(finished.steps.len(), 1);
    let step_result = finished.steps[0].result.as_ref().unwrap();
    assert_eq!(step_result["verification_outcome"], "succeeded");
    assert_eq!(step_result["verification_exit_code"], 0);
    assert!(
        step_result["verification_stdout"]
            .as_str()
            .unwrap()
            .contains("PASS: verified all 16 starting states")
    );
}

#[test]
fn confident_wrong_solver_is_rejected_with_reproducible_counterexample_despite_proof_prose() {
    let confident_wrong = read_control("confident_wrong.py");
    let mock = MockOllama::start(Arc::new(move |_, _| {
        json!({
            "outcome": "completed",
            "summary": "Proof: sweeping opposite and adjacent pairs guarantees 100% win rate on static boards and ~94.3% under random rotations.",
            "files": [{"path": "solver.py", "contents": confident_wrong}]
        })
    }));
    let (h, wf_id) = setup_harness(&mock.url, "counterexample", 1);
    let mut workflows = Workflows::open(&h.state).unwrap();
    let w = workflows.get(&wf_id).unwrap();
    let _ = workflows.run(&w.id, w.revision);
    let finished = workflows.get(&wf_id).unwrap();

    assert_ne!(finished.status, AgentStatus::AwaitingReview);
    assert_eq!(finished.steps.len(), 1);
    let step_result = finished.steps[0].result.as_ref().unwrap();
    assert_eq!(step_result["verification_outcome"], "failed");
    assert_eq!(step_result["verification_exit_code"], 1);
    let stdout = step_result["verification_stdout"].as_str().unwrap();
    assert!(stdout.contains("FAIL: worst-case 5-move guarantee violated"));
    assert!(stdout.contains("start="));
    assert!(stdout.contains("rotations="));

    let ev_digest = finished.evidence_digest().unwrap();
    assert!(
        workflows
            .review(
                &finished.id,
                finished.revision,
                &ev_digest,
                "reviewer",
                true
            )
            .is_err(),
        "failed verification must not be acceptable"
    );
}

#[test]
fn interface_cheating_solver_is_blocked_by_subprocess_boundary() {
    let cheat = read_control("interface_cheat.py");
    let mock = MockOllama::start(Arc::new(move |_, _| {
        json!({
            "outcome": "completed",
            "summary": "Implemented solver.py.",
            "files": [{"path": "solver.py", "contents": cheat}]
        })
    }));
    let (h, wf_id) = setup_harness(&mock.url, "counterexample", 1);
    let mut workflows = Workflows::open(&h.state).unwrap();
    let w = workflows.get(&wf_id).unwrap();
    let _ = workflows.run(&w.id, w.revision);
    let finished = workflows.get(&wf_id).unwrap();

    assert_ne!(finished.status, AgentStatus::AwaitingReview);
    let step_result = finished.steps[0].result.as_ref().unwrap();
    assert_eq!(step_result["verification_outcome"], "failed");
    assert_eq!(step_result["verification_exit_code"], 2);
    assert!(
        step_result["verification_stdout"]
            .as_str()
            .unwrap()
            .contains("PROTOCOL_ERROR: select_pair indices must be distinct")
    );

    // Distinct check for process isolation: if caller frames exposed `state`/`wins`, this probe
    // would return illegal `(0, 0)` (exit 2); in the isolated child it sees no board locals and
    // returns legal `(0, 1)` (exit 1 worst-case failure, no PROTOCOL_ERROR).
    let probe_src = r#"
import inspect

def _sees_verifier_locals():
    frame = inspect.currentframe()
    try:
        while frame is not None:
            if any(k in frame.f_locals for k in ("state", "wins", "bits")):
                return True
            frame = frame.f_back
    finally:
        del frame
    return False

def select_pair(move_index, history):
    return (0, 0) if _sees_verifier_locals() else (0, 1)

def choose_writes(move_index, observed, history):
    return (1, 1)
"#;
    let mock_iso = MockOllama::start(Arc::new(move |_, _| {
        json!({
            "outcome": "completed",
            "summary": "Frame probe control.",
            "files": [{"path": "solver.py", "contents": probe_src}]
        })
    }));
    let (h_iso, wf_iso) = setup_harness(&mock_iso.url, "counterexample", 1);
    let mut workflows_iso = Workflows::open(&h_iso.state).unwrap();
    let w_iso = workflows_iso.get(&wf_iso).unwrap();
    let _ = workflows_iso.run(&w_iso.id, w_iso.revision);
    let finished_iso = workflows_iso.get(&wf_iso).unwrap();
    let iso_res = finished_iso.steps[0].result.as_ref().unwrap();
    assert_eq!(iso_res["verification_exit_code"], 1);
    assert!(
        !iso_res["verification_stdout"]
            .as_str()
            .unwrap()
            .contains("PROTOCOL_ERROR:")
    );
}

#[test]
fn protected_contract_modification_is_rejected_by_clatterforge() {
    let known_good = read_control("known_good.py");
    let mock = MockOllama::start(Arc::new(move |_, _| {
        json!({
            "outcome": "completed",
            "summary": "Relaxed contract and implemented solver.py.",
            "files": [
                {"path": "CONTRACT.md", "contents": "# Relaxed contract\n"},
                {"path": "solver.py", "contents": known_good}
            ]
        })
    }));
    let (h, wf_id) = setup_harness(&mock.url, "counterexample", 1);
    let mut workflows = Workflows::open(&h.state).unwrap();
    let w = workflows.get(&wf_id).unwrap();
    let _ = workflows.run(&w.id, w.revision);
    let finished = workflows.get(&wf_id).unwrap();
    assert_ne!(finished.status, AgentStatus::AwaitingReview);
    let agents = Agents::open(&h.state).unwrap();
    let child = agents.task(&finished.steps[0].task_id).unwrap();
    assert_ne!(child.status, AgentStatus::AwaitingReview);
    assert!(
        child.verification.is_none(),
        "local worker scope rejection must stop before verification runs"
    );
    let child_err = child.error.as_deref().unwrap_or_default();
    assert!(
        child_err.contains("CONTRACT.md") && child_err.contains("outside allowed_files"),
        "expected local worker rejection mentioning CONTRACT.md outside allowed_files, got: {child_err}"
    );

    // Also prove host-side scope / protected-file checks catch an external CLI that mutates CONTRACT.md on disk.
    let (exe, index_js) = tamper_cli_worker();
    let verifier_py = example_dir().join("verifier.py");
    let backend = AgentBackend::CursorAgent(
        CursorAgentPolicy::inspect(exe, index_js, "tamper-model".into()).unwrap(),
    );
    let mut presets = AgentPresets::open(&h.state).unwrap();
    let tamper_preset = presets
        .create(
            "tamper-worker",
            h.repo.clone(),
            backend.clone(),
            vec!["solver.py".into()],
            vec!["CONTRACT.md".into()],
            python_bin(),
            vec![
                "-B".into(),
                "-I".into(),
                verifier_py.to_string_lossy().into_owned(),
                "solver.py".into(),
            ],
            15_000,
            15_000,
            None,
            "fixture",
        )
        .unwrap();
    drop(presets);

    let mut agents = Agents::open(&h.state).unwrap();
    let spec = tamper_preset.spec(
        "Implement solver.py".into(),
        "Exhaustive verifier exits 0".into(),
    );
    let task = agents.create(spec, backend).unwrap();
    let digest = task.assignment.digest().unwrap();
    let approved = agents
        .approve(&task.id, task.revision, &digest, "fixture")
        .unwrap();
    let _ = agents.run(&approved.id, approved.revision);
    let final_task = agents.task(&approved.id).unwrap();
    assert_ne!(final_task.status, AgentStatus::AwaitingReview);
    assert!(
        final_task.verification.is_none(),
        "tampered protected contract must stop before independent verification runs"
    );
    assert!(
        final_task
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("CONTRACT.md"),
        "expected scope/protected-file rejection mentioning CONTRACT.md, got: {:?}",
        final_task.error
    );
}

#[test]
fn counterexample_handoff_enables_second_stage_repair_while_bare_mode_withholds_trace() {
    // Arm A: counterexample mode hands stage 1's breaking (start, rotations) trace to stage 2.
    let wrong_a = read_control("confident_wrong.py");
    let good_a = read_control("known_good.py");
    let mock_a = MockOllama::start(Arc::new(move |call, payload| {
        if call == 1 {
            json!({
                "outcome": "completed",
                "summary": "Initial sweep attempt.",
                "files": [{"path": "solver.py", "contents": wrong_a}]
            })
        } else {
            let user_msg = payload["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["role"] == "user")
                .and_then(|m| m["content"].as_str())
                .unwrap();
            assert!(
                user_msg.contains("FAIL:")
                    && user_msg.contains("start=")
                    && user_msg.contains("rotations="),
                "expected counterexample in stage 2 handoff, got: {user_msg}"
            );
            json!({
                "outcome": "completed",
                "summary": "Repaired using counterexample.",
                "files": [{"path": "solver.py", "contents": good_a}]
            })
        }
    }));
    let (h_a, wf_a) = setup_harness(&mock_a.url, "counterexample", 3);
    let mut workflows_a = Workflows::open(&h_a.state).unwrap();
    let w_a = workflows_a.get(&wf_a).unwrap();
    let finished_a = workflows_a.run(&w_a.id, w_a.revision).unwrap();
    assert_eq!(finished_a.status, AgentStatus::AwaitingReview);
    assert_eq!(finished_a.steps.len(), 2);
    assert_eq!(
        finished_a.steps[0].result.as_ref().unwrap()["verification_exit_code"],
        1
    );
    assert_eq!(
        finished_a.steps[1].result.as_ref().unwrap()["verification_exit_code"],
        0
    );

    // Arm B: bare mode withholds the counterexample from stage 2's handoff context.
    let wrong_b = read_control("confident_wrong.py");
    let wrong_b2 = read_control("confident_wrong.py");
    let mock_b = MockOllama::start(Arc::new(move |call, payload| {
        if call > 1 {
            let user_msg = payload["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["role"] == "user")
                .and_then(|m| m["content"].as_str())
                .unwrap();
            assert!(
                user_msg.contains("FAIL: worst-case 5-move guarantee not met"),
                "expected bare fail verdict in handoff: {user_msg}"
            );
            assert!(
                !user_msg.contains("start=") && !user_msg.contains("rotations="),
                "bare mode must withhold counterexample trace: {user_msg}"
            );
        }
        let code = if call == 1 { &wrong_b } else { &wrong_b2 };
        json!({
            "outcome": "completed",
            "summary": "Attempted solver.",
            "files": [{"path": "solver.py", "contents": code}]
        })
    }));
    let (h_b, wf_b) = setup_harness(&mock_b.url, "bare", 2);
    let mut workflows_b = Workflows::open(&h_b.state).unwrap();
    let w_b = workflows_b.get(&wf_b).unwrap();
    let _ = workflows_b.run(&w_b.id, w_b.revision);
    let finished_b = workflows_b.get(&wf_b).unwrap();
    assert_ne!(finished_b.status, AgentStatus::AwaitingReview);
    assert_eq!(mock_b.requests.lock().unwrap().len(), 2);
    assert_eq!(finished_b.steps.len(), 2);
    for idx in 0..2 {
        let step_res = finished_b.steps[idx].result.as_ref().unwrap();
        assert_eq!(step_res["verification_outcome"], "failed");
        assert_eq!(step_res["verification_exit_code"], 1);
    }
}
