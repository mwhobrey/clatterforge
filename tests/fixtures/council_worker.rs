use std::{env, fs, path::PathBuf, process};

fn flag_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|v| v == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn extract_between<'a>(haystack: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let rest = haystack.split(start).nth(1)?;
    Some(rest.split(end).next().unwrap_or(rest))
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|v| v == "--version") {
        println!("council fixture 1.0.0");
        return;
    }
    if args.iter().any(|v| v == "--help") {
        println!(
            "--print --output-format --model --workspace --sandbox --json --ephemeral \
             --ignore-user-config --no-daemon --ask-for-approval --mode \
             --dangerously-skip-permissions --single --cwd --allow --deny --no-memory \
             --no-subagents --disable-web-search"
        );
        return;
    }
    if args.iter().any(|v| v == "models") {
        println!("codex-fixture\ngrok-fixture\nagy-fixture");
        return;
    }
    if args.iter().any(|v| v == "--verify") {
        let test_ok = fs::read_to_string("test_contract.txt")
            .map(|s| s.contains("frozen-council-test"))
            .unwrap_or(false);
        let impl_ok = fs::read_to_string("a.txt")
            .map(|s| s.starts_with("fixed-a"))
            .unwrap_or(false);
        process::exit(if test_ok && impl_ok { 0 } else { 3 });
    }

    let is_codex = args.iter().any(|v| v == "exec");
    let is_grok = args.iter().any(|v| v == "--cwd");
    let is_agy = !is_codex && args.iter().any(|v| v == "--mode");

    let workspace = if is_codex {
        flag_value(&args, "--cd")
    } else if is_grok {
        flag_value(&args, "--cwd")
    } else {
        flag_value(&args, "--workspace")
    }
    .map(PathBuf::from)
    .unwrap_or_else(|| env::current_dir().unwrap());

    let model = flag_value(&args, "--model").unwrap_or("unknown");
    let prompt = if is_codex {
        args.last().expect("codex prompt")
    } else {
        flag_value(&args, "-p").expect("-p prompt")
    };

    // Handle testgen / implementer AGENTLET_CONTRACT_V1 runs for end-to-end Mode A verification.
    if prompt.contains("AGENTLET_CONTRACT_V1") {
        let report = if prompt.contains("TESTGEN EPOCH CONTRACT") {
            let cases_section = prompt
                .split("REQUIRED COUNCIL FALSIFICATION CASES")
                .nth(1)
                .unwrap_or_else(|| {
                    panic!(
                        "testgen prompt did not include promoted council falsification_cases:\n{prompt}"
                    )
                });
            assert!(
                cases_section.contains("empty input returns Err"),
                "testgen falsification cases section missing expected case:\n{cases_section}"
            );
            fs::write(
                workspace.join("test_contract.txt"),
                "frozen-council-test-contract",
            )
            .unwrap();
            r#"{"schema_version":1,"outcome":"completed","summary":"Authored falsification tests","findings":[],"next_objective":null}"#
        } else {
            fs::write(workspace.join("a.txt"), "fixed-a").unwrap();
            r#"{"schema_version":1,"outcome":"completed","summary":"Implemented a.txt","findings":[],"next_objective":null}"#
        };
        if is_codex {
            println!(r#"{{"type":"thread.started","thread_id":"t-fix"}}"#);
            println!(r#"{{"type":"turn.started"}}"#);
            println!(
                r#"{{"type":"item.completed","item":{{"type":"agent_message","text":{:?}}}}}"#,
                report
            );
            println!(r#"{{"type":"turn.completed"}}"#);
        } else if is_agy {
            println!(r#"{{"status":"SUCCESS","response":{:?}}}"#, report);
        } else {
            println!(
                r#"{{"type":"result","subtype":"success","is_error":false,"result":{:?}}}"#,
                report
            );
        }
        return;
    }

    assert!(
        prompt.contains("COUNCIL_CONTRACT_V1"),
        "expected COUNCIL_CONTRACT_V1 prompt, got: {prompt}"
    );
    if is_codex {
        assert_eq!(flag_value(&args, "--sandbox"), Some("read-only"));
    }
    if is_grok {
        assert!(!args.iter().any(|a| a == "--allow"));
        assert_eq!(args.iter().filter(|a| *a == "--deny").count(), 3);
    }
    if is_agy {
        assert_eq!(flag_value(&args, "--mode"), Some("plan"));
        assert!(
            !args.iter().any(|a| a == "--dangerously-skip-permissions"),
            "council AGY seat must not keep --dangerously-skip-permissions"
        );
    }

    let input_path = extract_between(prompt, "Read-only input brief: ", " (sha256: ")
        .expect("input brief path in prompt");
    let input_brief = fs::read_to_string(input_path)
        .unwrap_or_else(|e| panic!("failed reading host input brief {input_path}: {e}"));
    assert!(!input_brief.is_empty());

    let seat_id = extract_between(prompt, "Seat: ", " (preset `").unwrap_or("unknown-seat");

    if model.contains("fail-once") {
        if let Some(council_ws_dir) = workspace.parent() {
            let sentinel_path = council_ws_dir.join(format!("fail_once_{seat_id}"));
            if !sentinel_path.exists() {
                fs::write(&sentinel_path, b"failed-once").unwrap();
                eprintln!("simulated transient failure for {seat_id}");
                process::exit(2);
            }
        }
    }

    if model.contains("dirty-writer") {
        fs::write(workspace.join("unauthorized.txt"), "should-fail-zero-diff").unwrap();
    }
    if model.contains("ignored-writer") {
        fs::write(workspace.join("ignored.log"), "should-fail-ignored-zero-diff").unwrap();
    }
    if model.contains("commit-writer") {
        fs::write(workspace.join("a.txt"), "committed-inside-worktree").unwrap();
        let add_ok = process::Command::new("git")
            .args(["-C", workspace.to_str().unwrap(), "add", "a.txt"])
            .status()
            .unwrap()
            .success();
        assert!(add_ok);
        let commit_ok = process::Command::new("git")
            .args([
                "-C",
                workspace.to_str().unwrap(),
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "unauthorized council commit",
            ])
            .status()
            .unwrap()
            .success();
        assert!(commit_ok);
    }

    let is_round2 = prompt.contains("Round 2 - Adversarial Cross-Examination");
    let pad = "x".repeat(360);
    let report_json = if !is_round2 {
        let cases_json = if model.contains("many-cases") {
            let items: Vec<String> = (1..=8)
                .map(|i| format!("\"structured-only-case-r1-{i}-{pad}\""))
                .collect();
            format!("[{}]", items.join(","))
        } else {
            "[\"empty input returns Err\",\"oversized input rejected before allocation\"]".to_string()
        };
        format!(
            "{{\"schema_version\":1,\"summary\":\"Round 1 scrutiny from {seat_id} ({model})\",\"assumptions_to_verify\":[\"Parser rejects empty slices\"],\"proposed_steps_or_findings\":[\"Audit boundary checks in a.txt\"],\"risks\":[\"Silent fallback on invalid input\"],\"falsification_cases\":{cases_json}}}"
        )
    } else {
        let mut peer_ids = Vec::new();
        for line in prompt.lines() {
            if let Some(rest) = line.strip_prefix("- Peer seat `") {
                if let Some(peer) = rest.split('`').next() {
                    let peer_path = extract_between(line, "): ", " (sha256: ")
                        .expect("peer artifact path in round 2 prompt");
                    assert!(
                        fs::metadata(peer_path).is_ok(),
                        "peer artifact missing: {peer_path}"
                    );
                    peer_ids.push(peer.to_string());
                }
            }
        }
        let target = peer_ids
            .first()
            .cloned()
            .unwrap_or_else(|| "unknown-peer".into());
        let other = peer_ids.get(1).cloned().unwrap_or_else(|| target.clone());
        let cases_json = if model.contains("many-cases") {
            let mut items: Vec<String> = (1..=7)
                .map(|i| format!("\"structured-only-case-r2-{i}-{pad}\""))
                .collect();
            items.push("\"empty input returns Err\"".to_string());
            format!("[{}]", items.join(","))
        } else {
            "[\"empty input returns Err\",\"nul byte inside payload returns Err\"]".to_string()
        };
        format!(
            "{{\"schema_version\":1,\"summary\":\"Round 2 cross-examination from {seat_id}\",\"agreements\":[\"Zero-diff boundary preserved\"],\"challenges\":[{{\"target_seat\":\"{target}\",\"claim\":\"Audit boundary checks in a.txt\",\"critique\":\"Does not check NUL byte rejection\",\"evidence\":\"input brief boundary spec\"}}],\"unresolved_disputes\":[{{\"topic\":\"Error recovery policy\",\"positions\":[\"{seat_id}: fail closed on truncation\",\"{other}: allow explicit retry\"],\"why_unresolved\":\"Needs operator policy choice\"}}],\"falsification_cases\":{cases_json}}}"
        )
    };

    if is_codex {
        println!(r#"{{"type":"thread.started","thread_id":"t-council"}}"#);
        println!(r#"{{"type":"turn.started"}}"#);
        println!(
            r#"{{"type":"item.completed","item":{{"type":"agent_message","text":{:?}}}}}"#,
            report_json
        );
        println!(r#"{{"type":"turn.completed"}}"#);
    } else if is_grok {
        println!(
            "{}",
            serde_json_escape_grok(&report_json)
        );
    } else if is_agy {
        println!(r#"{{"status":"SUCCESS","response":{:?}}}"#, report_json);
    } else {
        println!(
            r#"{{"type":"result","subtype":"success","is_error":false,"result":{:?}}}"#,
            report_json
        );
    }
}

fn serde_json_escape_grok(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!(r#"{{"stopReason":"end_turn","text":"{escaped}"}}"#)
}
