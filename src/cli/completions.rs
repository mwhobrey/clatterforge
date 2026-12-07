//! Shell completion generation and opt-in alias snippets (expanded in Issue #97).

use anyhow::Result;
use clap::ValueEnum;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

#[derive(clap::Args, Debug)]
pub struct CompletionsArgs {
    pub shell: Shell,
    /// Command name to bind completions to (defaults to invoked executable stem).
    #[arg(long)]
    pub command: Option<String>,
    /// Optional personal shell alias to emit alongside completions (e.g. `forge`).
    #[arg(long)]
    pub alias: Option<String>,
}

pub fn run(args: &CompletionsArgs, invoked_name: &str) -> Result<()> {
    let target = args.command.as_deref().unwrap_or(invoked_name);
    match args.shell {
        Shell::Bash => {
            println!("# bash completion for {target} (full generator arrives in #97)");
        }
        Shell::Zsh => {
            println!("#compdef {target}");
        }
        Shell::Fish => {
            println!("# fish completion for {target}");
        }
        Shell::Powershell => {
            println!("# PowerShell completion for {target}");
        }
    }
    if let Some(alias) = &args.alias {
        println!("# Opt-in alias snippet: alias {alias}='{target}'");
    }
    Ok(())
}
