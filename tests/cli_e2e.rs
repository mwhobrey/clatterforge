use clatterforge::process::ExecutionPolicy;
use clatterforge::store::Store;
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;

struct ServerGuard {
    child: Child,
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn bin_clatterforge() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_clatterforge"))
}

fn bin_clforge() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_clforge"))
}

fn bin_clatter() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_clatter"))
}

fn isolated_git_env(cmd: &mut Command, home_root: &Path) {
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "CONDUCTOR_STATE",
        "CLATTERFORGE_TOKEN",
        "CLATTERFORGE_CONFIG",
    ] {
        cmd.env_remove(var);
    }
    cmd.env(
        "GIT_CONFIG_GLOBAL",
        if cfg!(windows) { "NUL" } else { "/dev/null" },
    )
    .env(
        "GIT_CONFIG_SYSTEM",
        if cfg!(windows) { "NUL" } else { "/dev/null" },
    )
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("HOME", home_root)
    .env("USERPROFILE", home_root)
    .env("APPDATA", home_root.join("AppData").join("Roaming"))
    .env("LOCALAPPDATA", home_root.join("AppData").join("Local"))
    .env("XDG_CONFIG_HOME", home_root.join(".config"))
    .env("XDG_DATA_HOME", home_root.join(".local").join("share"));
}

fn run_with_bin(
    exe: &Path,
    cwd: &Path,
    state: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
) -> Output {
    let home_root = state.parent().unwrap_or(state).join("e2e-home");
    let _ = fs::create_dir_all(&home_root);
    let mut cmd = Command::new(exe);
    cmd.current_dir(cwd);
    isolated_git_env(&mut cmd, &home_root);
    cmd.env("CLATTERFORGE_STATE", state).args(args);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn setup_repo(root: &Path, name: &str) -> PathBuf {
    let repo = root.join(name);
    let home_root = root.join("e2e-home");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&home_root).unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "core.autocrlf", "false"],
    ] {
        let mut cmd = Command::new("git");
        isolated_git_env(&mut cmd, &home_root);
        assert!(
            cmd.arg("-C")
                .arg(&repo)
                .args(&args)
                .status()
                .unwrap()
                .success()
        );
    }
    fs::write(repo.join("README.md"), "# E2E Fixture Repo\n").unwrap();
    fs::write(repo.join("AGENTS.md"), "Keep edits minimal.\n").unwrap();
    let mut add_cmd = Command::new("git");
    isolated_git_env(&mut add_cmd, &home_root);
    assert!(
        add_cmd
            .arg("-C")
            .arg(&repo)
            .args(["add", "."])
            .status()
            .unwrap()
            .success()
    );
    let mut commit_cmd = Command::new("git");
    isolated_git_env(&mut commit_cmd, &home_root);
    assert!(
        commit_cmd
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=E2E Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "core.hooksPath=",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "initial commit",
            ])
            .status()
            .unwrap()
            .success()
    );
    repo
}

fn http_health_ok(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(1500),
    ) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let req =
        format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut resp = String::new();
    let _ = stream.read_to_string(&mut resp);
    resp.starts_with("HTTP/1.1 200") || resp.starts_with("HTTP/1.0 200")
}

fn spawn_serve(state: &Path, port: u16) -> ServerGuard {
    let child = Command::new(bin_clatterforge())
        .arg("--state")
        .arg(state)
        .env_remove("CLATTERFORGE_CONFIG")
        .env_remove("CONDUCTOR_STATE")
        .args(["serve", "--port", &port.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut guard = ServerGuard { child };
    let deadline = Instant::now() + Duration::from_secs(15);
    let token_path = state.join("serve-token");
    loop {
        if let Ok(Some(status)) = guard.child.try_wait() {
            panic!("serve exited prematurely with {status}");
        }
        if token_path.is_file()
            && fs::read_to_string(&token_path)
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
            && http_health_ok(port)
        {
            break;
        }
        assert!(Instant::now() < deadline, "serve did not start in time");
        std::thread::sleep(Duration::from_millis(50));
    }
    guard
}

#[test]
fn multi_name_binaries_have_command_parity_and_read_only_doctor() {
    let dir = TempDir::new().unwrap();
    let repo = setup_repo(dir.path(), "repo");

    for (idx, (name, exe)) in [
        ("clatterforge", bin_clatterforge()),
        ("clforge", bin_clforge()),
        ("clatter", bin_clatter()),
    ]
    .into_iter()
    .enumerate()
    {
        let missing_state = dir.path().join(format!("uncreated-state-{idx}"));
        let ver = run_with_bin(&exe, &repo, &missing_state, &["--version"], &[]);
        assert!(ver.status.success(), "{name} --version failed");

        let help = run_with_bin(&exe, &repo, &missing_state, &["--help"], &[]);
        assert!(help.status.success(), "{name} --help failed");
        let help_text = String::from_utf8_lossy(&help.stdout);
        for cmd in [
            "new",
            "status",
            "approve",
            "run",
            "review",
            "apply",
            "deliver",
            "doctor",
            "completions",
        ] {
            assert!(help_text.contains(cmd), "{name} --help missing {cmd}");
        }

        let doc = run_with_bin(
            &exe,
            &repo,
            &missing_state,
            &["--by", "E2E Operator", "--json", "doctor"],
            &[],
        );
        assert!(
            doc.status.success(),
            "{name} doctor failed: {}",
            String::from_utf8_lossy(&doc.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&doc.stdout).unwrap();
        assert_eq!(report["command"], name);
        assert_eq!(report["state"]["exists"], false);
        assert_eq!(report["state"]["database_initialized"], false);
        assert_eq!(report["actor"]["name"], "E2E Operator");
        assert!(
            !missing_state.exists(),
            "{name} doctor must not create missing state dir"
        );
    }

    assert!(!repo.join(".clatterforge").exists());
    assert!(!repo.join(".conductor").exists());
}

#[test]
fn full_local_daily_driver_loop_diff_logs_verdicts_and_legacy_aliases() {
    let dir = TempDir::new().unwrap();
    let repo_a = setup_repo(dir.path(), "repo-a");
    let repo_b = setup_repo(dir.path(), "repo-b");
    let state = dir.path().join("state");
    fs::create_dir_all(&state).unwrap();

    let mut store = Store::open(&state).unwrap();
    let (repo_a_id, _) = store.register(&repo_a).unwrap();
    let (repo_b_id, _) = store.register(&repo_b).unwrap();
    let policy = ExecutionPolicy::new(&bin_clatterforge()).unwrap();
    let task_a = store
        .create(
            &repo_a_id,
            "E2E daily-driver task A".into(),
            "Verify change in repo A".into(),
            "e2e-ok\n".into(),
            16384,
            policy.clone(),
        )
        .unwrap();
    let _task_b = store
        .create(
            &repo_b_id,
            "E2E task B in other repo".into(),
            "Verify change in repo B".into(),
            "other\n".into(),
            16384,
            policy,
        )
        .unwrap();
    let assign_digest = task_a.assignment.digest().unwrap();
    drop(store);

    let clforge = bin_clforge();
    let clatter = bin_clatter();

    // `status --here --json` filters strictly to repo_a when cwd is repo_a.
    let status_here = run_with_bin(
        &clforge,
        &repo_a,
        &state,
        &["status", "--here", "--json"],
        &[],
    );
    assert!(status_here.status.success());
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&status_here.stdout).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], task_a.id);

    // Non-interactive `approve` without explicit `--revision`/`--digest` refuses with exit code 2.
    let missing_guard = run_with_bin(
        &clforge,
        &repo_a,
        &state,
        &["--by", "E2E Operator", "approve", &task_a.id],
        &[],
    );
    assert_eq!(missing_guard.status.code(), Some(2));

    // Approve with exact revision and digest.
    let approved = run_with_bin(
        &clforge,
        &repo_a,
        &state,
        &[
            "--json",
            "--by",
            "E2E Operator",
            "approve",
            &task_a.id,
            "--revision",
            "1",
            "--digest",
            &assign_digest,
        ],
        &[],
    );
    assert!(approved.status.success());

    // Run at revision 2.
    let ran = run_with_bin(
        &clforge,
        &repo_a,
        &state,
        &["--json", "run", &task_a.id, "--revision", "2"],
        &[],
    );
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let ran_json: serde_json::Value = serde_json::from_slice(&ran.stdout).unwrap();
    assert_eq!(ran_json["status"], "awaiting_review");
    let evidence = ran_json["evidence_digest"].as_str().unwrap().to_string();
    let rev = ran_json["revision"].as_u64().unwrap().to_string();

    // Separate verdicts rendered clearly on human `show`.
    let show_human = run_with_bin(
        &clatter,
        &repo_a,
        &state,
        &["--no-color", "show", &task_a.id],
        &[],
    );
    assert!(show_human.status.success());
    let show_text = String::from_utf8_lossy(&show_human.stdout);
    assert!(show_text.contains("verdicts:"));
    assert!(show_text.contains("process:"));
    assert!(show_text.contains("verification:"));
    assert!(show_text.contains("review:"));

    // `diff --json` and `diff --no-color`.
    let diff_json_out = run_with_bin(
        &clforge,
        &repo_a,
        &state,
        &["diff", &task_a.id, "--json"],
        &[],
    );
    assert!(diff_json_out.status.success());
    let diff_json: serde_json::Value = serde_json::from_slice(&diff_json_out.stdout).unwrap();
    assert_eq!(diff_json["task_id"], task_a.id);

    let diff_plain = run_with_bin(
        &clforge,
        &repo_a,
        &state,
        &["diff", &task_a.id, "--no-color"],
        &[],
    );
    assert!(diff_plain.status.success());
    assert!(!String::from_utf8_lossy(&diff_plain.stdout).contains("\x1b["));

    // `logs <task> --stream verifier --json`.
    let logs_out = run_with_bin(
        &clatter,
        &repo_a,
        &state,
        &["logs", &task_a.id, "--stream", "verifier", "--json"],
        &[],
    );
    assert!(logs_out.status.success());
    let logs_json: serde_json::Value = serde_json::from_slice(&logs_out.stdout).unwrap();
    assert_eq!(logs_json["stream"], "verifier");

    // Review --accept.
    let accepted = run_with_bin(
        &clforge,
        &repo_a,
        &state,
        &[
            "--json",
            "--by",
            "E2E Operator",
            "review",
            &task_a.id,
            "--revision",
            &rev,
            "--digest",
            &evidence,
            "--accept",
        ],
        &[],
    );
    assert!(accepted.status.success());
    let accepted_json: serde_json::Value = serde_json::from_slice(&accepted.stdout).unwrap();
    assert_eq!(accepted_json["status"], "accepted");

    // Legacy commands continue working identically.
    for legacy_args in [
        vec!["board", "--json"],
        vec!["board-show", &task_a.id, "--json"],
        vec!["global-stop-status", "--json"],
        vec!["store", "show", &task_a.id, "--summary", "--json"],
    ] {
        let out = run_with_bin(&clatter, &repo_a, &state, &legacy_args, &[]);
        assert!(
            out.status.success(),
            "legacy command {:?} failed: {}",
            legacy_args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    assert!(!repo_a.join(".clatterforge").exists());
    assert!(!repo_b.join(".clatterforge").exists());
}

#[test]
fn serve_stop_resume_reconcile_and_completions_work_end_to_end() {
    let dir = TempDir::new().unwrap();
    let repo = setup_repo(dir.path(), "repo");
    let state = dir.path().join("state");
    fs::create_dir_all(&state).unwrap();

    let port = free_port();
    fs::write(state.join("cli.toml"), format!("local_port = {port}\n")).unwrap();
    let _server = spawn_serve(&state, port);
    let clforge = bin_clforge();

    // Confirm auto-discovery actually bound to HTTP before testing stop/resume.
    let doc_http = run_with_bin(&clforge, &repo, &state, &["--json", "doctor"], &[]);
    assert!(doc_http.status.success());
    let doc_http_json: serde_json::Value = serde_json::from_slice(&doc_http.stdout).unwrap();
    assert_eq!(doc_http_json["transport"]["mode"], "http");
    assert_eq!(doc_http_json["transport"]["server_reachable"], true);

    // Stop / status / resume through auto-discovered HTTP serve.
    let stop_out = run_with_bin(
        &clforge,
        &repo,
        &state,
        &[
            "--json",
            "--by",
            "E2E Operator",
            "stop",
            "--reason",
            "drill",
        ],
        &[],
    );
    assert!(
        stop_out.status.success(),
        "{}",
        String::from_utf8_lossy(&stop_out.stderr)
    );
    let stop_json: serde_json::Value = serde_json::from_slice(&stop_out.stdout).unwrap();
    assert_eq!(stop_json["state"]["stopped"], true);

    let stop_status = run_with_bin(&clforge, &repo, &state, &["stop", "status", "--json"], &[]);
    assert!(stop_status.status.success());
    let stop_status_json: serde_json::Value = serde_json::from_slice(&stop_status.stdout).unwrap();
    assert_eq!(stop_status_json["stopped"], true);

    let resume_out = run_with_bin(
        &clforge,
        &repo,
        &state,
        &[
            "--json",
            "--by",
            "E2E Operator",
            "resume",
            "--reason",
            "clear",
        ],
        &[],
    );
    assert!(resume_out.status.success());
    let resume_json: serde_json::Value = serde_json::from_slice(&resume_out.stdout).unwrap();
    assert_eq!(resume_json["stopped"], false);

    // Wrong token with explicit `--url` fails closed with exit 6.
    let url = format!("http://127.0.0.1:{port}");
    let bad_auth = run_with_bin(
        &clforge,
        &repo,
        &state,
        &["--url", &url, "--json", "status"],
        &[("CLATTERFORGE_TOKEN", "wrong-token")],
    );
    assert_eq!(bad_auth.status.code(), Some(6));

    // `--local` forces direct Local mode even while `serve` is running.
    let doc_local = run_with_bin(
        &clforge,
        &repo,
        &state,
        &["--local", "--json", "doctor"],
        &[],
    );
    assert!(doc_local.status.success());
    let doc_local_json: serde_json::Value = serde_json::from_slice(&doc_local.stdout).unwrap();
    assert_eq!(doc_local_json["transport"]["mode"], "local");

    // Shell completions for all 4 shells with opt-in `forge` alias, and rejection of bad alias.
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let comp = run_with_bin(
            &clforge,
            &repo,
            &state,
            &["completions", shell, "--alias", "forge"],
            &[],
        );
        assert!(comp.status.success(), "completions {shell} failed");
        let text = String::from_utf8_lossy(&comp.stdout);
        assert!(text.contains("clforge") && text.contains("forge"));
    }
    let bad_alias = run_with_bin(
        &clforge,
        &repo,
        &state,
        &["completions", "bash", "--alias", "forge;rm"],
        &[],
    );
    assert_eq!(bad_alias.status.code(), Some(2));
}
