use std::{env, fs, path::PathBuf};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        println!("codex-cli 0.166.0");
        return;
    }
    if args.iter().any(|a| a == "--help") {
        println!(
            "exec --json --ephemeral --ignore-user-config --no-daemon --sandbox --ask-for-approval --color --model --cd"
        );
        return;
    }
    let cd = args
        .iter()
        .position(|a| a == "--cd")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from)
        .unwrap_or_else(|| env::current_dir().unwrap());
    let prompt = args.last().cloned().unwrap_or_default();
    if prompt.contains("TAMPER_WORKTREE") {
        // Deliberately violate the read-only decomposer invariant.
        fs::write(cd.join("tamper.txt"), "unauthorized write\n").unwrap();
    }
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--sandbox" && w[1] == "read-only"),
        "expected read-only sandbox flag, got args: {:?}",
        args
    );
    let inner = r#"{"schema_version":1,"summary":"split","nodes":[{"id":"fix-a","title":"Fix a","objective":"Update a.txt","acceptance":"verifier exits 0","allowed_files":["a.txt"]}]}"#;
    let escaped = inner.replace('\\', "\\\\").replace('"', "\\\"");
    println!("{{\"type\":\"thread.started\",\"thread_id\":\"decomposer-1\"}}");
    println!("{{\"type\":\"turn.started\"}}");
    println!(
        "{{\"type\":\"item.completed\",\"item\":{{\"type\":\"agent_message\",\"text\":\"{escaped}\"}}}}"
    );
    println!("{{\"type\":\"turn.completed\"}}");
}
