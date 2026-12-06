//! Live A/B benchmark comparing counterexample-guided repair against bare pass/fail feedback.
//!
//! Runs against a local Ollama model (`local`), Cursor CLI (`cursor`), or Grok Build CLI (`grok`)
//! in throwaway Git repositories and state directories. Never runs under `cargo test`.
//!
//! ```text
//! CLATTERFORGE_ADV_MODEL=gemma4:26b \
//! CLATTERFORGE_ADV_PYTHON=/path/to/python \
//! CLATTERFORGE_ADV_OUT=/path/to/output-dir \
//!   cargo bench --bench adversarial_counterexample_ab
//! ```
//!
//! Optional: `CLATTERFORGE_ADV_BACKEND` (`local`, `cursor`, or `grok`, default `local`),
//! `CLATTERFORGE_ADV_ENDPOINT` (default `http://127.0.0.1:11434`),
//! `CLATTERFORGE_ADV_CURSOR_NODE` + `CLATTERFORGE_ADV_CURSOR_INDEX_JS` (for `cursor`),
//! `CLATTERFORGE_ADV_GROK_EXE` (for `grok`),
//! `CLATTERFORGE_ADV_MAX_STEPS` (default `4`), `CLATTERFORGE_ADV_TRIALS` (default `1`),
//! `CLATTERFORGE_ADV_VARIANT` (`equal` or `alternating`, default `equal`).

use clatterforge::{
    agent_preset::AgentPresets,
    agents::{AgentBackend, AgentStatus, CursorAgentPolicy, GrokAgentPolicy, LocalAgentPolicy},
    repository::git,
    workflow::{Workflows, builtin_router_config},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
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
    let out = cmd.output().expect("run fixture git");
    assert!(
        out.status.success(),
        "fixture git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn contract_text(variant: &str) -> String {
    let base = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("adversarial-verifier")
            .join("CONTRACT.md"),
    )
    .expect("read CONTRACT.md");
    if variant == "alternating" {
        format!(
            "{base}\n\n## Active Variant Override\n\nThis run evaluates the **alternating** variant: win states are `0101` and `1010`.\n"
        )
    } else {
        format!(
            "{base}\n\n## Active Variant\n\nThis run evaluates the **equal** variant: win states are `0000` and `1111`.\n"
        )
    }
}

struct ArmConfig<'a> {
    variant: &'a str,
    backend_kind: &'a str,
    backend: AgentBackend,
    python: &'a Path,
    max_steps: usize,
}

fn build_backend(backend_kind: &str, model: &str, endpoint: &str) -> AgentBackend {
    match backend_kind {
        "local" => {
            let worker_exe = PathBuf::from(env!("CARGO_BIN_EXE_clatterforge"));
            AgentBackend::Local(
                LocalAgentPolicy::inspect(
                    &worker_exe,
                    endpoint.to_string(),
                    model.to_string(),
                    None,
                )
                .unwrap(),
            )
        }
        "cursor" => {
            let node = PathBuf::from(
                env("CLATTERFORGE_ADV_CURSOR_NODE").expect("set CLATTERFORGE_ADV_CURSOR_NODE"),
            );
            let index_js = PathBuf::from(
                env("CLATTERFORGE_ADV_CURSOR_INDEX_JS")
                    .expect("set CLATTERFORGE_ADV_CURSOR_INDEX_JS"),
            );
            AgentBackend::CursorAgent(
                CursorAgentPolicy::inspect(&node, &index_js, model.to_string()).unwrap(),
            )
        }
        "grok" => {
            let grok_exe = PathBuf::from(
                env("CLATTERFORGE_ADV_GROK_EXE").expect("set CLATTERFORGE_ADV_GROK_EXE"),
            );
            AgentBackend::Grok(GrokAgentPolicy::inspect(&grok_exe, model.to_string()).unwrap())
        }
        other => {
            panic!("CLATTERFORGE_ADV_BACKEND must be 'local', 'cursor', or 'grok', got {other}")
        }
    }
}

fn run_arm(arm_dir: &Path, arm_name: &str, mode: &str, cfg: &ArmConfig<'_>) -> Value {
    let variant = cfg.variant;
    let backend = cfg.backend.clone();
    let python = cfg.python;
    let max_steps = cfg.max_steps;
    let repo = arm_dir.join("repo");
    let state = arm_dir.join("state");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&state).unwrap();

    let ex_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("adversarial-verifier");
    fs::write(repo.join("CONTRACT.md"), contract_text(variant)).unwrap();
    fs::copy(ex_dir.join("solver_stub.py"), repo.join("solver.py")).unwrap();

    fixture_git(&repo, &["init", "-b", "main"]);
    fixture_git(&repo, &["config", "core.autocrlf", "false"]);
    fixture_git(&repo, &["config", "core.longpaths", "true"]);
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
            "adversarial verifier live A/B fixture",
        ],
    );

    let verifier_py = ex_dir.join("verifier.py");
    let verify_args = vec![
        "-B".to_string(),
        "-I".to_string(),
        verifier_py.to_string_lossy().into_owned(),
        "--mode".to_string(),
        mode.to_string(),
        "--variant".to_string(),
        variant.to_string(),
        "solver.py".to_string(),
    ];

    let mut presets = AgentPresets::open(&state).unwrap();
    presets
        .create(
            "solver-worker",
            repo.clone(),
            backend,
            vec!["solver.py".into()],
            vec!["CONTRACT.md".into()],
            python.to_path_buf(),
            verify_args,
            900_000,
            60_000,
            Some(240_000),
            "adv-ab",
        )
        .unwrap();
    drop(presets);

    let mut workflows = Workflows::open(&state).unwrap();
    workflows
        .create_profile(
            "adv-ab".into(),
            builtin_router_config(&state),
            vec![(
                "solver-worker".into(),
                "Implement select_pair and choose_writes in solver.py per CONTRACT.md".into(),
            )],
            max_steps,
            5_000,
            "adv-ab".into(),
        )
        .unwrap();
    let created = workflows
        .create(
            "adv-ab",
            format!(
                "Implement select_pair and choose_writes in solver.py to satisfy CONTRACT.md ({variant} variant) in at most 5 moves across all 16 starting states and adversarial rotations. Edit only solver.py and leave no extra files or __pycache__ directories in the repository."
            ),
            "The external exhaustive adversarial verifier exits 0.".into(),
        )
        .unwrap();
    let digest = created.assignment.digest().unwrap();
    let approved = workflows
        .approve(&created.id, created.revision, &digest, "adv-ab")
        .unwrap();

    let started = Instant::now();
    let run_result = workflows.run(&approved.id, approved.revision);
    let elapsed = started.elapsed();
    let finished = workflows.get(&approved.id).unwrap();

    let refs = git(
        &repo,
        &[
            "for-each-ref",
            "--sort=version:refname",
            "--format=%(refname)",
            &format!("refs/conductor/workflows/{}/", approved.id),
        ],
    )
    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    .unwrap_or_default();
    let last_ref = refs
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(str::to_owned);
    let final_solver = last_ref
        .as_deref()
        .and_then(|r| git(&repo, &["show", &format!("{r}:solver.py")]).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned());

    let steps: Vec<Value> = finished
        .steps
        .iter()
        .map(|s| {
            let r = s.result.clone().unwrap_or(Value::Null);
            json!({
                "worker": s.worker,
                "execution_outcome": r["execution_outcome"],
                "verification_outcome": r["verification_outcome"],
                "verification_exit_code": r["verification_exit_code"],
                "verification_stdout": r["verification_stdout"],
                "verification_stderr": r["verification_stderr"],
                "agent_summary": r["agent_summary"],
            })
        })
        .collect();

    let passed = finished.status == AgentStatus::AwaitingReview;
    let step1_passed = finished
        .steps
        .first()
        .and_then(|s| s.result.as_ref())
        .is_some_and(|r| r["verification_exit_code"] == 0);
    let recovered_after_failure = passed && !step1_passed && finished.steps.len() > 1;

    json!({
        "arm": arm_name,
        "verifier_mode": mode,
        "status": format!("{:?}", finished.status),
        "passed": passed,
        "step1_passed": step1_passed,
        "recovered_after_failure": recovered_after_failure,
        "steps_used": finished.steps.len(),
        "elapsed_seconds": elapsed.as_secs_f64(),
        "run_error": run_result.as_ref().err().map(|e| format!("{e:#}")),
        "workflow_error": finished.error,
        "steps": steps,
        "final_solver": final_solver,
    })
}

fn main() {
    let model = env("CLATTERFORGE_ADV_MODEL").expect("set CLATTERFORGE_ADV_MODEL");
    let python =
        PathBuf::from(env("CLATTERFORGE_ADV_PYTHON").expect("set CLATTERFORGE_ADV_PYTHON"));
    let out = PathBuf::from(env("CLATTERFORGE_ADV_OUT").expect("set CLATTERFORGE_ADV_OUT"));
    let endpoint =
        env("CLATTERFORGE_ADV_ENDPOINT").unwrap_or_else(|| "http://127.0.0.1:11434".into());
    let max_steps: usize = env("CLATTERFORGE_ADV_MAX_STEPS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(4);
    let trials: usize = env("CLATTERFORGE_ADV_TRIALS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let variant = env("CLATTERFORGE_ADV_VARIANT").unwrap_or_else(|| "equal".into());
    assert!(
        variant == "equal" || variant == "alternating",
        "CLATTERFORGE_ADV_VARIANT must be 'equal' or 'alternating'"
    );

    let backend_kind = env("CLATTERFORGE_ADV_BACKEND").unwrap_or_else(|| "local".into());
    let backend = build_backend(&backend_kind, &model, &endpoint);

    let slug: String = model
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let run_dir = clatterforge::repository::canonical(&{
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        fs::create_dir_all(&out).unwrap();
        let nonce = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let dir = out.join(format!("{backend_kind}-{slug}-{variant}-{stamp}-{nonce}"));
        fs::create_dir(&dir).unwrap();
        dir
    })
    .unwrap();

    let cfg = ArmConfig {
        variant: &variant,
        backend_kind: &backend_kind,
        backend,
        python: &python,
        max_steps,
    };
    let mut trial_reports = Vec::new();
    for trial in 1..=trials {
        let trial_dir = run_dir.join(format!("trial-{trial}"));
        fs::create_dir_all(&trial_dir).unwrap();
        let arm_a = run_arm(
            &trial_dir.join("arm-a"),
            "counterexample",
            "counterexample",
            &cfg,
        );
        let arm_b = run_arm(&trial_dir.join("arm-b"), "bare", "bare", &cfg);
        trial_reports.push(json!({
            "trial": trial,
            "counterexample": arm_a,
            "bare": arm_b,
        }));
    }

    let a_passes = trial_reports
        .iter()
        .filter(|t| t["counterexample"]["passed"] == true)
        .count();
    let b_passes = trial_reports
        .iter()
        .filter(|t| t["bare"]["passed"] == true)
        .count();
    let a_recovers = trial_reports
        .iter()
        .filter(|t| t["counterexample"]["recovered_after_failure"] == true)
        .count();
    let b_recovers = trial_reports
        .iter()
        .filter(|t| t["bare"]["recovered_after_failure"] == true)
        .count();

    let report = json!({
        "backend": cfg.backend_kind,
        "model": model,
        "endpoint": if cfg.backend_kind == "local" { Some(&endpoint) } else { None },
        "variant": variant,
        "max_steps": max_steps,
        "trials": trials,
        "summary": {
            "counterexample_passes": a_passes,
            "bare_passes": b_passes,
            "counterexample_recovered_after_failure": a_recovers,
            "bare_recovered_after_failure": b_recovers,
        },
        "results": trial_reports,
    });
    fs::write(
        run_dir.join("report.json"),
        serde_json::to_string_pretty(&report).unwrap(),
    )
    .unwrap();
    println!(
        "ADV_AB backend={} model={model} variant={variant} trials={trials} counterexample_pass={a_passes}/{trials} (recovered={a_recovers}) bare_pass={b_passes}/{trials} (recovered={b_recovers})",
        cfg.backend_kind
    );
}
