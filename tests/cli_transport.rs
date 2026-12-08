use clatterforge::store::Store;
use std::{
    fs,
    net::TcpListener,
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

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_clatterforge"))
}

use std::io::{Read, Write};
use std::net::TcpStream;

fn run_cli(state: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(bin());
    cmd.arg("--state").arg(state).args(args);
    cmd.env_remove("CLATTERFORGE_TOKEN")
        .env_remove("CLATTERFORGE_CONFIG")
        .env_remove("CONDUCTOR_STATE");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn setup_git_cmd(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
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
    .arg("-C")
    .arg(repo);
    cmd
}

fn setup_repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "core.autocrlf", "false"],
    ] {
        assert!(setup_git_cmd(&repo).args(&args).status().unwrap().success());
    }
    fs::write(repo.join("README.md"), "# fixture\n").unwrap();
    fs::write(repo.join("AGENTS.md"), "Keep scope small.\n").unwrap();
    assert!(
        setup_git_cmd(&repo)
            .args(["add", "."])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        setup_git_cmd(&repo)
            .args([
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
                "init",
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
    let mut cmd = Command::new(bin());
    cmd.arg("--state")
        .arg(state)
        .env_remove("CLATTERFORGE_CONFIG")
        .env_remove("CONDUCTOR_STATE")
        .args(["serve", "--port", &port.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = cmd.spawn().unwrap();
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
fn hybrid_transport_auto_discovers_local_serve_and_enforces_fail_closed_http_modes() {
    let dir = TempDir::new().unwrap();
    let repo = setup_repo(dir.path());
    let state = dir.path().join("state");
    fs::create_dir_all(&state).unwrap();

    // Seed one fixture task locally before starting `serve`.
    let mut store = Store::open(&state).unwrap();
    let (repo_id, _) = store.register(&repo).unwrap();
    let policy = clatterforge::process::ExecutionPolicy::new(&bin()).unwrap();
    let task = store
        .create(
            &repo_id,
            "Hybrid transport fixture".into(),
            "Verify result file".into(),
            "transport-ok\n".into(),
            16384,
            policy,
        )
        .unwrap();
    let assign_digest = task.assignment.digest().unwrap();
    drop(store);

    let port = free_port();
    fs::write(state.join("cli.toml"), format!("local_port = {port}\n")).unwrap();
    let _server = spawn_serve(&state, port);

    // 1. Default auto-discovery sees `serve-token` + healthy loopback server -> Http transport.
    let doc = run_cli(&state, &["--json", "doctor"], &[]);
    assert!(
        doc.status.success(),
        "{}",
        String::from_utf8_lossy(&doc.stderr)
    );
    let doc_json: serde_json::Value = serde_json::from_slice(&doc.stdout).unwrap();
    assert_eq!(doc_json["transport"]["mode"], "http");
    assert!(
        doc_json["transport"]["url"]
            .as_str()
            .unwrap()
            .contains(&format!("127.0.0.1:{port}")),
        "expected HTTP transport in auto mode, got: {doc_json}"
    );
    assert_eq!(doc_json["transport"]["server_reachable"], true);

    // 2. `--local` forces direct Local transport even while `serve` is running.
    let doc_local = run_cli(&state, &["--local", "--json", "doctor"], &[]);
    assert!(doc_local.status.success());
    let doc_local_json: serde_json::Value = serde_json::from_slice(&doc_local.stdout).unwrap();
    assert_eq!(doc_local_json["transport"]["mode"], "local");

    // 3. Full approve -> run -> review lifecycle pinned over explicit HTTP `--url`,
    //    plus wrong-digest precondition exit code 5 and stale-revision exit code 5.
    let url = format!("http://127.0.0.1:{port}");
    let wrong_digest = run_cli(
        &state,
        &[
            "--url",
            &url,
            "--json",
            "--by",
            "Fixture Operator",
            "approve",
            &task.id,
            "--revision",
            "1",
            "--digest",
            "0000000000000000000000000000000000000000000000000000000000000000",
        ],
        &[],
    );
    assert_eq!(wrong_digest.status.code(), Some(5));

    let approved = run_cli(
        &state,
        &[
            "--url",
            &url,
            "--json",
            "--by",
            "Fixture Operator",
            "approve",
            &task.id,
            "--revision",
            "1",
            "--digest",
            &assign_digest,
        ],
        &[],
    );
    assert!(
        approved.status.success(),
        "{}",
        String::from_utf8_lossy(&approved.stderr)
    );
    let approved_json: serde_json::Value = serde_json::from_slice(&approved.stdout).unwrap();
    assert_eq!(approved_json["status"], "approved");

    // Stale revision over HTTP returns exit code 5 (PreconditionRefused).
    let stale = run_cli(
        &state,
        &["--url", &url, "--json", "run", &task.id, "--revision", "1"],
        &[],
    );
    assert_eq!(stale.status.code(), Some(5));

    let ran = run_cli(
        &state,
        &["--url", &url, "--json", "run", &task.id, "--revision", "2"],
        &[],
    );
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let ran_json: serde_json::Value = serde_json::from_slice(&ran.stdout).unwrap();
    assert_eq!(ran_json["status"], "awaiting_review");
    let evidence_digest = ran_json["evidence_digest"].as_str().unwrap();
    let rev = ran_json["revision"].as_u64().unwrap().to_string();

    let reviewed = run_cli(
        &state,
        &[
            "--url",
            &url,
            "--json",
            "--by",
            "Fixture Operator",
            "review",
            &task.id,
            "--revision",
            &rev,
            "--digest",
            evidence_digest,
            "--accept",
        ],
        &[],
    );
    assert!(
        reviewed.status.success(),
        "{}",
        String::from_utf8_lossy(&reviewed.stderr)
    );
    let reviewed_json: serde_json::Value = serde_json::from_slice(&reviewed.stdout).unwrap();
    assert_eq!(reviewed_json["status"], "accepted");

    // 4. Wrong token with explicit `--url` fails closed with exit code 6 (AuthRefused).
    let bad_auth = run_cli(
        &state,
        &["--url", &url, "--json", "status"],
        &[("CLATTERFORGE_TOKEN", "wrong-token")],
    );
    assert_eq!(bad_auth.status.code(), Some(6));

    // 5. Unreachable `--url` fails closed (never silently falls back to local state).
    let dead_port = free_port();
    let dead_url = format!("http://127.0.0.1:{dead_port}");
    let dead = run_cli(&state, &["--url", &dead_url, "--json", "status"], &[]);
    assert!(!dead.status.success());

    // 6. Local-only commands refuse explicit `--url`.
    let local_only_refused = run_cli(&state, &["--url", &url, "store", "list"], &[]);
    assert!(!local_only_refused.status.success());
    assert!(
        String::from_utf8_lossy(&local_only_refused.stderr).contains("local state only"),
        "{}",
        String::from_utf8_lossy(&local_only_refused.stderr)
    );
}
