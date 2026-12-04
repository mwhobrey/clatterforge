// Stands in for the `agy` CLI during onboarding discovery only: a version, the headless flags
// `AgyAgentPolicy::inspect` requires, and a failing `models` listing so onboarding uses its
// built-in catalog. Never runs a model.
use std::env;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => println!("agy 0.0.0-fake"),
        Some("--help") => eprintln!(
            "Usage of agy:\n  --dangerously-skip-permissions\n  --mode string\n  --model string\n  --output-format string\n  --print\n"
        ),
        _ => std::process::exit(2),
    }
}
