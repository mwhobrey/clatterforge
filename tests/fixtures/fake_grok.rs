// Stands in for the Grok Build CLI (`grok`). The probe output copies what grok 1.0.97 printed
// on Windows on November 30, 2026: a pretty-printed `--output-format json` document, a
// `models` listing with a bulleted "Available models:" section, and a headless run that exits 0
// even when a write was refused. Never spends a real credit.
use std::{env, fs};

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => println!("grok 1.0.97-fake (000000000000) [stable]"),
        Some("--help") => println!(
            "Options:\n  --allow <RULE>\n  --cwd <CWD>\n  --deny <RULE>\n  --disable-web-search\n  -m, --model <MODEL>\n  --no-memory\n  --no-subagents\n  --output-format <OUTPUT_FORMAT>\n  --sandbox <PROFILE>\n  -p, --single [<PROMPT>]\n"
        ),
        Some("models") => println!(
            "You are logged in with grok.com.\n\nDefault model: grok-4.7\n\nAvailable models:\n  * grok-4.7 (default)\n  - grok-4.7-build-fast\n  - grok-4.6\n  - grok-4.5\n"
        ),
        Some("-p") => {
            let cwd = flag(&args, "--cwd").expect("--cwd required");
            let allows_edit = args
                .windows(2)
                .any(|pair| pair[0] == "--allow" && pair[1] == "Edit");
            let refuse = flag(&args, "-p").is_some_and(|prompt| prompt.contains("REFUSE"));
            // "REFUSE" does the edit but still reports "cancelled", so a verifier that would pass
            // cannot be what stops the run: only the completion check can.
            if allows_edit && refuse {
                fs::write(format!("{cwd}/src/result.txt"), "fixed by fake grok").unwrap();
            }
            let (stop, text) = if allows_edit && !refuse {
                fs::write(format!("{cwd}/src/result.txt"), "fixed by fake grok").unwrap();
                ("end_turn", "done")
            } else {
                eprintln!("permission required: Write was not run, as a headless run cannot ask for approval");
                ("cancelled", "I will write the file.")
            };
            println!(
                "{{\n  \"text\": \"{text}\",\n  \"stopReason\": \"{stop}\",\n  \"usage\": {{\"input_tokens\": 1, \"output_tokens\": 1}}\n}}"
            );
        }
        other => {
            eprintln!("unexpected fake-grok invocation: {other:?}");
            std::process::exit(2);
        }
    }
}
