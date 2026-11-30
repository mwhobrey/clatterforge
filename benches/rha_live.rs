//! Live two-epoch run against a real local model. This is an explicitly invoked benchmark, not a
//! test: it needs a running Ollama server, takes minutes, and its result depends on the model, so
//! it lives under `benches/` and never runs with `cargo test`.
//!
//! Workload: a parser and a consumer, listed consumer-first, plus a test-contract specialist.
//! The flow under test is testgen (the verifier must fail against the stubs) -> freeze ->
//! implementation, with the consumer free to defer on the parser. Everything runs in a
//! throwaway repository and state folder; the model writes real code that the independent
//! verifier then executes on this machine, so run it only on a machine where that is acceptable.
//!
//! ```text
//! CLATTERFORGE_RHA_MODEL=gemma4:26b \
//! CLATTERFORGE_RHA_PYTHON=/path/to/python \
//! CLATTERFORGE_RHA_OUT=/path/to/output-dir \
//!   cargo bench --bench rha_live
//! ```
//!
//! Optional: `CLATTERFORGE_RHA_ENDPOINT` (default `http://127.0.0.1:11434`) and
//! `CLATTERFORGE_RHA_MAX_STEPS` (default 6). A JSON report is written to
//! `<out>/<model>-<unix seconds>/report.json`; earlier runs are never overwritten.

use clatterforge::{
    agent_preset::AgentPresets,
    agentlet::{Capability, Definition},
    agents::{AgentBackend, LocalAgentPolicy},
    repository::git,
    workflow::{Workflows, builtin_router_config},
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, time::Instant};

const SPEC: &str = "\
# Directive spec

`parser.py` exposes `parse_directive(text)` and `ParseResult`.

`ParseResult` is a dataclass with three fields: `name` (str), `args` (list of str) and
`error` (str or None).

`parse_directive(text)` splits `text` on whitespace.
- The first token, lower-cased, is `name`; the remaining tokens, unchanged, are `args`.
- `error` is None for valid input.
- Empty or whitespace-only input returns `ParseResult(name='', args=[], error='empty input')`.

`consumer.py` exposes `describe(text)`, which uses `parse_directive` and returns a string.
- If the result has an error, return `'ERROR: ' + error`.
- Otherwise return `name(arg1, arg2, ...)`: the name, then the args joined by `', '` in
  parentheses. With no args that is `name()`.
";

const PARSER_STUB: &str = "\
\"\"\"Directive parser. Out of date: it does not follow SPEC.md yet.\"\"\"


def parse_directive(text):
    return text.split()
";

const CONSUMER_STUB: &str = "\
\"\"\"Directive consumer. Not implemented yet.\"\"\"
from parser import parse_directive


def describe(text):
    raise NotImplementedError
";

fn implementer(id: &str, purpose: &str) -> Definition {
    Definition {
        schema_version: 1,
        id: id.into(),
        version: 1,
        purpose: purpose.into(),
        instructions: "Implement only the file you are assigned, exactly as SPEC.md describes. \
                       If a file you depend on is not ready, defer instead of editing it."
            .into(),
        capability: Capability::EditApprovedFiles,
        completion_gate: false,
        require_review_evidence: false,
        error_grammars: Vec::new(),
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn main() {
    rha_live_two_epoch_with_a_local_model();
}

fn rha_live_two_epoch_with_a_local_model() {
    let model = env("CLATTERFORGE_RHA_MODEL").expect("set CLATTERFORGE_RHA_MODEL");
    let python =
        PathBuf::from(env("CLATTERFORGE_RHA_PYTHON").expect("set CLATTERFORGE_RHA_PYTHON"));
    let out = PathBuf::from(env("CLATTERFORGE_RHA_OUT").expect("set CLATTERFORGE_RHA_OUT"));
    let endpoint =
        env("CLATTERFORGE_RHA_ENDPOINT").unwrap_or_else(|| "http://127.0.0.1:11434".into());
    let max_steps: usize = env("CLATTERFORGE_RHA_MAX_STEPS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(6);

    let slug: String = model
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    // A fresh directory per run: earlier reports are evidence and are never overwritten, and two
    // model names that slug alike cannot collide.
    let run_dir = clatterforge::repository::canonical(&{
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        fs::create_dir_all(&out).unwrap();
        let dir = out.join(format!("{slug}-{stamp}"));
        // `create_dir` fails when the path exists, so two runs can never share a directory.
        fs::create_dir(&dir).unwrap_or_else(|error| {
            panic!(
                "run directory {} could not be reserved: {error}",
                dir.display()
            )
        });
        dir
    })
    .unwrap();
    let repo = run_dir.join("repo");
    let state = run_dir.join("state");
    fs::create_dir_all(repo.join("tests")).unwrap();
    fs::create_dir_all(&state).unwrap();

    fs::write(repo.join("SPEC.md"), SPEC).unwrap();
    fs::write(repo.join("parser.py"), PARSER_STUB).unwrap();
    fs::write(repo.join("consumer.py"), CONSUMER_STUB).unwrap();
    fs::write(repo.join("tests").join("README.md"), "Tests live here.\n").unwrap();
    git(&repo, &["init", "-b", "main"]).unwrap();
    git(&repo, &["config", "core.autocrlf", "false"]).unwrap();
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
            "directive spec with out-of-date stubs",
        ],
    )
    .unwrap();

    let worker_exe = PathBuf::from(env!("CARGO_BIN_EXE_clatterforge"));
    let backend = AgentBackend::Local(
        LocalAgentPolicy::inspect(&worker_exe, endpoint.clone(), model.clone(), None).unwrap(),
    );
    let verify_args: Vec<String> = ["-B", "-m", "unittest", "discover", "-s", "tests"]
        .iter()
        .map(|s| s.to_string())
        .collect();

    let mut presets = AgentPresets::open(&state).unwrap();
    // The catalog order is deliberately consumer first, then parser, then the test contract.
    for (preset, spec_name, files, definition) in [
        (
            "base-consumer",
            "implement-consumer",
            vec!["consumer.py".to_string()],
            implementer("implementer-consumer", "Implement consumer.py"),
        ),
        (
            "base-parser",
            "implement-parser",
            vec!["parser.py".to_string()],
            implementer("implementer-parser", "Implement parser.py"),
        ),
        (
            "base-testgen",
            "testgen-contract",
            vec!["tests/test_contract.py".to_string()],
            clatterforge::onboard::standard_testgen_definition(),
        ),
    ] {
        presets
            .create(
                preset,
                repo.clone(),
                backend.clone(),
                files,
                vec!["SPEC.md".into()],
                python.clone(),
                verify_args.clone(),
                // Hard cap 15 min; runs over 120 s need an inactivity limit. The worker streams
                // progress, so 4 min covers a cold load of a large model.
                900_000,
                60_000,
                Some(240_000),
                "rha-live",
            )
            .unwrap();
        presets
            .bind_agentlet(preset, spec_name, definition, "rha-live")
            .unwrap();
    }
    drop(presets);

    let mut workflows = Workflows::open(&state).unwrap();
    workflows
        .create_profile(
            "rha-live".into(),
            builtin_router_config(&state),
            vec![
                ("implement-consumer".into(), "Implement consumer.py".into()),
                ("implement-parser".into(), "Implement parser.py".into()),
                (
                    "testgen-contract".into(),
                    "Write the executable test contract in tests/test_contract.py".into(),
                ),
            ],
            max_steps,
            5_000,
            "rha-live".into(),
        )
        .unwrap();
    let created = workflows
        .create(
            "rha-live",
            "Implement parse_directive and ParseResult in parser.py and describe in consumer.py, as SPEC.md describes."
                .into(),
            "The executable tests in tests/ pass. They are run with `python -m unittest discover -s tests`              using only the Python standard library, so write unittest.TestCase classes that import the project modules (parser, consumer) directly and import no third-party package."
            .into(),
        )
        .unwrap();
    let digest = created.assignment.digest().unwrap();
    let approved = workflows
        .approve(&created.id, created.revision, &digest, "rha-live")
        .unwrap();

    let started = Instant::now();
    let run_result = workflows.run(&approved.id, approved.revision);
    let elapsed = started.elapsed();
    let finished = workflows.get(&approved.id).unwrap();

    // Final candidate files, read from the last stage checkpoint the forge recorded.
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
    let mut files = serde_json::Map::new();
    if let Some(reference) = &last_ref {
        for name in ["parser.py", "consumer.py", "tests/test_contract.py"] {
            let text = git(&repo, &["show", &format!("{reference}:{name}")])
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                .unwrap_or_else(|_| "(not present)".into());
            files.insert(name.into(), Value::String(text));
        }
    }

    let steps: Vec<Value> = finished
        .steps
        .iter()
        .map(|step| {
            let result = step.result.clone().unwrap_or(Value::Null);
            json!({
                "worker": step.worker,
                "execution_outcome": result["execution_outcome"],
                "verification_outcome": result["verification_outcome"],
                "agentlet_outcome": result["agentlet_result"]["outcome"],
                "blocked_on_paths": result["agentlet_result"]["blocked_on_paths"],
                "agentlet_summary": result["agentlet_result"]["summary"],
                "testgen_epoch_frozen": result["testgen_epoch_frozen"],
                "testgen_vacuous_pass": result["testgen_vacuous_pass"],
                "verification_stdout": result["verification_stdout"],
                "verification_stderr": result["verification_stderr"],
            })
        })
        .collect();
    let workers: Vec<&str> = finished.steps.iter().map(|s| s.worker.as_str()).collect();
    let report = json!({
        "model": model,
        "endpoint": endpoint,
        "max_steps": max_steps,
        "status": format!("{:?}", finished.status),
        "run_error": run_result.as_ref().err().map(|e| format!("{e:#}")),
        "workflow_error": finished.error,
        "elapsed_seconds": elapsed.as_secs_f64(),
        "worker_sequence": workers,
        "contract_frozen": finished.steps.iter().any(|s| s.result.as_ref().is_some_and(|r| r["testgen_epoch_frozen"] == true)),
        "deferral_occurred": finished.steps.iter().any(|s| s.result.as_ref().is_some_and(|r| r["agentlet_result"]["outcome"] == "deferred")),
        "steps": steps,
        "final_files": files,
    });
    fs::write(
        run_dir.join("report.json"),
        serde_json::to_string_pretty(&report).unwrap(),
    )
    .unwrap();
    println!(
        "RHA_LIVE model={} status={:?} seconds={:.1} sequence={:?} frozen={} deferral={}",
        model,
        finished.status,
        elapsed.as_secs_f64(),
        workers,
        report["contract_frozen"],
        report["deferral_occurred"]
    );
}
