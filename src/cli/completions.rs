//! Shell completion generation and opt-in alias helpers (ADR 0019, Issue #97).

use crate::cli::build_command;
use crate::cli::transport::{ExitCode, ExitError};
use anyhow::Result;
use clap::{Command, ValueEnum};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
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

#[derive(Debug, Clone)]
struct LeafEntry {
    name: String,
    about: String,
    flags: Vec<String>,
}

#[derive(Debug, Clone)]
struct TopEntry {
    name: String,
    about: String,
    flags: Vec<String>,
    subcommands: Vec<LeafEntry>,
}

#[derive(Debug, Clone)]
struct CommandSchema {
    global_flags: Vec<String>,
    commands: Vec<TopEntry>,
}

/// Validates a shell command or alias identifier against `^[A-Za-z0-9_-]+$`.
pub fn validate_command_name(name: &str) -> Result<()> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ExitError::new(
            ExitCode::Usage,
            format!("invalid command or alias identifier '{name}'; expected ^[A-Za-z0-9_-]+$"),
        )
        .into());
    }
    Ok(())
}

fn sanitize_ident(name: &str) -> String {
    name.replace('-', "_")
}

fn collect_flags(cmd: &Command) -> Vec<String> {
    let mut flags = BTreeSet::new();
    for arg in cmd.get_arguments() {
        if arg.is_hide_set() {
            continue;
        }
        if let Some(long) = arg.get_long() {
            flags.insert(format!("--{long}"));
        }
        if let Some(short) = arg.get_short() {
            flags.insert(format!("-{short}"));
        }
    }
    flags.into_iter().collect()
}

fn extract_about(cmd: &Command) -> String {
    cmd.get_about()
        .map(|s| {
            s.to_string()
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_string()
        })
        .unwrap_or_default()
}

fn collect_schema(cmd: &Command) -> CommandSchema {
    let global_flags = collect_flags(cmd);
    let mut commands = Vec::new();
    for sub in cmd.get_subcommands() {
        if sub.is_hide_set() || sub.get_name() == "help" {
            continue;
        }
        let mut subcommands = Vec::new();
        for leaf in sub.get_subcommands() {
            if leaf.is_hide_set() || leaf.get_name() == "help" {
                continue;
            }
            subcommands.push(LeafEntry {
                name: leaf.get_name().to_string(),
                about: extract_about(leaf),
                flags: collect_flags(leaf),
            });
        }
        commands.push(TopEntry {
            name: sub.get_name().to_string(),
            about: extract_about(sub),
            flags: collect_flags(sub),
            subcommands,
        });
    }
    CommandSchema {
        global_flags,
        commands,
    }
}

fn escape_single_quoted(s: &str) -> String {
    s.replace('\'', "'\\''")
}

fn escape_fish(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

fn escape_powershell(s: &str) -> String {
    s.replace('\'', "''")
}

fn generate_bash(schema: &CommandSchema, target: &str, alias: Option<&str>) -> String {
    let fn_name = format!("_clatterforge_complete_{}", sanitize_ident(target));
    let top_words: Vec<&str> = schema.commands.iter().map(|c| c.name.as_str()).collect();
    let mut out = String::new();
    out.push_str(&format!("# Bash completion for {target}\n"));
    out.push_str(&format!("{fn_name}() {{\n"));
    out.push_str("    local cur prev cmd subcmd\n");
    out.push_str("    cur=\"${COMP_WORDS[COMP_CWORD]}\"\n");
    out.push_str("    cmd=\"${COMP_WORDS[1]:-}\"\n");
    out.push_str("    subcmd=\"${COMP_WORDS[2]:-}\"\n\n");
    out.push_str("    if [[ $COMP_CWORD -eq 1 ]]; then\n");
    out.push_str(&format!(
        "        COMPREPLY=($(compgen -W \"{} {}\" -- \"$cur\"))\n",
        top_words.join(" "),
        schema.global_flags.join(" ")
    ));
    out.push_str("        return 0\n");
    out.push_str("    fi\n\n");
    out.push_str("    case \"$cmd\" in\n");
    for top in &schema.commands {
        out.push_str(&format!("        {})\n", top.name));
        if !top.subcommands.is_empty() {
            let child_words: Vec<&str> = top.subcommands.iter().map(|s| s.name.as_str()).collect();
            out.push_str("            if [[ $COMP_CWORD -eq 2 ]]; then\n");
            out.push_str(&format!(
                "                COMPREPLY=($(compgen -W \"{} {} {}\" -- \"$cur\"))\n",
                child_words.join(" "),
                top.flags.join(" "),
                schema.global_flags.join(" ")
            ));
            out.push_str("                return 0\n");
            out.push_str("            fi\n");
            out.push_str("            case \"$subcmd\" in\n");
            for leaf in &top.subcommands {
                out.push_str(&format!("                {})\n", leaf.name));
                out.push_str(&format!(
                    "                    COMPREPLY=($(compgen -W \"{} {} {}\" -- \"$cur\"))\n",
                    leaf.flags.join(" "),
                    top.flags.join(" "),
                    schema.global_flags.join(" ")
                ));
                out.push_str("                    return 0\n");
                out.push_str("                    ;;\n");
            }
            out.push_str("            esac\n");
        }
        out.push_str(&format!(
            "            COMPREPLY=($(compgen -W \"{} {}\" -- \"$cur\"))\n",
            top.flags.join(" "),
            schema.global_flags.join(" ")
        ));
        out.push_str("            return 0\n");
        out.push_str("            ;;\n");
    }
    out.push_str("    esac\n");
    out.push_str(&format!(
        "    COMPREPLY=($(compgen -W \"{}\" -- \"$cur\"))\n",
        schema.global_flags.join(" ")
    ));
    out.push_str("}\n");
    out.push_str(&format!("complete -F {fn_name} {target}\n"));
    if let Some(alias_name) = alias {
        out.push('\n');
        out.push_str(&format!("# Opt-in personal alias '{alias_name}'\n"));
        out.push_str(&format!("alias {alias_name}='{target}'\n"));
        out.push_str(&format!("complete -F {fn_name} {alias_name}\n"));
    }
    out
}

fn generate_zsh(schema: &CommandSchema, target: &str, alias: Option<&str>) -> String {
    let fn_name = format!("_{}", sanitize_ident(target));
    let mut header_cmds = vec![target.to_string()];
    if let Some(a) = alias {
        header_cmds.push(a.to_string());
    }

    let mut out = String::new();
    out.push_str(&format!("#compdef {}\n\n", header_cmds.join(" ")));
    out.push_str(&format!("{fn_name}() {{\n"));
    out.push_str("    local -a commands subcommands flags\n");
    out.push_str("    if (( CURRENT == 2 )); then\n");
    out.push_str("        commands=(\n");
    for top in &schema.commands {
        let desc = escape_single_quoted(&top.about);
        out.push_str(&format!("            '{}:{}'\n", top.name, desc));
    }
    out.push_str("        )\n");
    out.push_str("        _describe -t commands 'command' commands\n");
    out.push_str("        return\n");
    out.push_str("    fi\n\n");
    out.push_str("    case \"$words[2]\" in\n");
    for top in &schema.commands {
        out.push_str(&format!("        {})\n", top.name));
        if !top.subcommands.is_empty() {
            out.push_str("            if (( CURRENT == 3 )); then\n");
            out.push_str("                subcommands=(\n");
            for leaf in &top.subcommands {
                let desc = escape_single_quoted(&leaf.about);
                out.push_str(&format!("                    '{}:{}'\n", leaf.name, desc));
            }
            out.push_str("                )\n");
            out.push_str("                _describe -t subcommands 'subcommand' subcommands\n");
            out.push_str("                return\n");
            out.push_str("            fi\n");
            out.push_str("            case \"$words[3]\" in\n");
            for leaf in &top.subcommands {
                let all_flags: Vec<String> = leaf
                    .flags
                    .iter()
                    .chain(top.flags.iter())
                    .chain(schema.global_flags.iter())
                    .map(|f| format!("'{f}'"))
                    .collect();
                out.push_str(&format!("                {})\n", leaf.name));
                out.push_str(&format!(
                    "                    flags=({})\n",
                    all_flags.join(" ")
                ));
                out.push_str("                    compadd -- $flags\n");
                out.push_str("                    return\n");
                out.push_str("                    ;;\n");
            }
            out.push_str("            esac\n");
        }
        let top_flags: Vec<String> = top
            .flags
            .iter()
            .chain(schema.global_flags.iter())
            .map(|f| format!("'{f}'"))
            .collect();
        out.push_str(&format!("            flags=({})\n", top_flags.join(" ")));
        out.push_str("            compadd -- $flags\n");
        out.push_str("            ;;\n");
    }
    out.push_str("    esac\n");
    out.push_str("}\n");
    out.push_str(&format!("compdef {fn_name} {target}\n"));
    if let Some(alias_name) = alias {
        out.push('\n');
        out.push_str(&format!("# Opt-in personal alias '{alias_name}'\n"));
        out.push_str(&format!("alias {alias_name}='{target}'\n"));
        out.push_str(&format!("compdef {fn_name} {alias_name}\n"));
    }
    out
}

fn generate_fish(schema: &CommandSchema, target: &str, alias: Option<&str>) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Fish completion for {target}\n"));
    out.push_str(&format!("complete -c {target} -e\n\n"));

    for flag in &schema.global_flags {
        if let Some(long) = flag.strip_prefix("--") {
            out.push_str(&format!("complete -c {target} -l {long}\n"));
        } else if let Some(short) = flag.strip_prefix('-') {
            out.push_str(&format!("complete -c {target} -s {short}\n"));
        }
    }
    out.push('\n');

    for top in &schema.commands {
        let desc = escape_fish(&top.about);
        out.push_str(&format!(
            "complete -c {target} -f -n '__fish_use_subcommand' -a {} -d '{}'\n",
            top.name, desc
        ));
        for flag in &top.flags {
            if let Some(long) = flag.strip_prefix("--") {
                out.push_str(&format!(
                    "complete -c {target} -n '__fish_seen_subcommand_from {}' -l {long}\n",
                    top.name
                ));
            }
        }
        for leaf in &top.subcommands {
            let leaf_desc = escape_fish(&leaf.about);
            out.push_str(&format!(
                "complete -c {target} -f -n '__fish_seen_subcommand_from {}; and not __fish_seen_subcommand_from {}' -a {} -d '{}'\n",
                top.name, leaf.name, leaf.name, leaf_desc
            ));
            for flag in &leaf.flags {
                if let Some(long) = flag.strip_prefix("--") {
                    out.push_str(&format!(
                        "complete -c {target} -n '__fish_seen_subcommand_from {}; and __fish_seen_subcommand_from {}' -l {long}\n",
                        top.name, leaf.name
                    ));
                }
            }
        }
    }

    if let Some(alias_name) = alias {
        out.push('\n');
        out.push_str(&format!("# Opt-in personal alias '{alias_name}'\n"));
        out.push_str(&format!(
            "function {alias_name} --wraps {target} --description 'Opt-in alias for {target}'\n"
        ));
        out.push_str(&format!("    {target} $argv\n"));
        out.push_str("end\n");
        out.push_str(&format!("complete -c {alias_name} -w {target}\n"));
    }
    out
}

fn generate_powershell(schema: &CommandSchema, target: &str, alias: Option<&str>) -> String {
    let mut out = String::new();
    out.push_str(&format!("# PowerShell completion for {target}\n"));
    out.push_str("$__clatterforgeCompleter = {\n");
    out.push_str("    param($wordToComplete, $commandAst, $cursorPosition)\n");
    out.push_str("    $tokens = @()\n");
    out.push_str("    foreach ($elem in $commandAst.CommandElements) {\n");
    out.push_str("        $text = $elem.ToString()\n");
    out.push_str("        if (-not $text.StartsWith('-')) { $tokens += $text }\n");
    out.push_str("    }\n");
    out.push_str("    $topCommands = @(\n");
    for top in &schema.commands {
        let name = escape_powershell(&top.name);
        let about = if top.about.is_empty() {
            name.clone()
        } else {
            escape_powershell(&top.about)
        };
        out.push_str(&format!(
            "        @{{ Name = '{name}'; Tooltip = '{about}' }}\n"
        ));
    }
    out.push_str("    )\n");
    out.push_str("    $subcommands = @{\n");
    for top in &schema.commands {
        if !top.subcommands.is_empty() {
            let vals: Vec<String> = top
                .subcommands
                .iter()
                .map(|s| format!("'{}'", escape_powershell(&s.name)))
                .collect();
            out.push_str(&format!(
                "        '{}' = @({})\n",
                escape_powershell(&top.name),
                vals.join(", ")
            ));
        }
    }
    out.push_str("    }\n");
    out.push_str("    $flagsByCmd = @{\n");
    let global_list: Vec<String> = schema
        .global_flags
        .iter()
        .map(|f| format!("'{}'", escape_powershell(f)))
        .collect();
    out.push_str(&format!(
        "        '__global__' = @({})\n",
        global_list.join(", ")
    ));
    for top in &schema.commands {
        let mut all_flags: Vec<String> = top.flags.clone();
        for leaf in &top.subcommands {
            all_flags.extend(leaf.flags.iter().cloned());
        }
        let quoted: Vec<String> = all_flags
            .iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|f| format!("'{}'", escape_powershell(f)))
            .collect();
        out.push_str(&format!(
            "        '{}' = @({})\n",
            escape_powershell(&top.name),
            quoted.join(", ")
        ));
    }
    out.push_str("    }\n\n");
    out.push_str("    $candidates = @()\n");
    out.push_str("    if ($wordToComplete.StartsWith('-')) {\n");
    out.push_str("        $candidates += $flagsByCmd['__global__']\n");
    out.push_str("        if ($tokens.Count -ge 2 -and $flagsByCmd.ContainsKey($tokens[1])) {\n");
    out.push_str("            $candidates += $flagsByCmd[$tokens[1]]\n");
    out.push_str("        }\n");
    out.push_str("        $candidates | Sort-Object -Unique | Where-Object { $_ -like \"$wordToComplete*\" } | ForEach-Object {\n");
    out.push_str("            [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterName', $_)\n");
    out.push_str("        }\n");
    out.push_str("        return\n");
    out.push_str("    }\n");
    out.push_str(
        "    if ($tokens.Count -le 1 -or ($tokens.Count -eq 2 -and $wordToComplete -ne '')) {\n",
    );
    out.push_str("        $topCommands | Where-Object { $_.Name -like \"$wordToComplete*\" } | ForEach-Object {\n");
    out.push_str("            [System.Management.Automation.CompletionResult]::new($_.Name, $_.Name, 'Command', $_.Tooltip)\n");
    out.push_str("        }\n");
    out.push_str("        return\n");
    out.push_str("    }\n");
    out.push_str("    $cmd = $tokens[1]\n");
    out.push_str("    if ($subcommands.ContainsKey($cmd)) {\n");
    out.push_str("        $subcommands[$cmd] | Where-Object { $_ -like \"$wordToComplete*\" } | ForEach-Object {\n");
    out.push_str(
        "            [System.Management.Automation.CompletionResult]::new($_, $_, 'Command', $_)\n",
    );
    out.push_str("        }\n");
    out.push_str("    }\n");
    out.push_str("}\n");
    out.push_str(&format!(
        "Register-ArgumentCompleter -Native -CommandName '{}' -ScriptBlock $__clatterforgeCompleter\n",
        escape_powershell(target)
    ));
    if let Some(alias_name) = alias {
        out.push('\n');
        out.push_str(&format!("# Opt-in personal alias '{alias_name}'\n"));
        out.push_str(&format!(
            "Set-Alias -Name '{}' -Value '{}'\n",
            escape_powershell(alias_name),
            escape_powershell(target)
        ));
        out.push_str(&format!(
            "Register-ArgumentCompleter -Native -CommandName '{}' -ScriptBlock $__clatterforgeCompleter\n",
            escape_powershell(alias_name)
        ));
    }
    out
}

pub fn generate_completion_script(args: &CompletionsArgs, invoked_name: &str) -> Result<String> {
    let target = args.command.as_deref().unwrap_or(invoked_name);
    validate_command_name(target)?;
    if let Some(alias) = &args.alias {
        validate_command_name(alias)?;
    }

    let cmd = build_command(target);
    let schema = collect_schema(&cmd);
    Ok(match args.shell {
        Shell::Bash => generate_bash(&schema, target, args.alias.as_deref()),
        Shell::Zsh => generate_zsh(&schema, target, args.alias.as_deref()),
        Shell::Fish => generate_fish(&schema, target, args.alias.as_deref()),
        Shell::Powershell => generate_powershell(&schema, target, args.alias.as_deref()),
    })
}

pub fn run(args: &CompletionsArgs, invoked_name: &str) -> Result<()> {
    let script = generate_completion_script(args, invoked_name)?;
    print!("{script}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on_large_stack<F: FnOnce() + Send + 'static>(f: F) {
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(f)
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn generates_completions_for_all_shells_without_hidden_commands() {
        on_large_stack(|| {
            for shell in [Shell::Bash, Shell::Zsh, Shell::Fish, Shell::Powershell] {
                let script = generate_completion_script(
                    &CompletionsArgs {
                        shell,
                        command: Some("clforge".into()),
                        alias: Some("forge".into()),
                    },
                    "clatterforge",
                )
                .unwrap();
                for expected in [
                    "new",
                    "status",
                    "approve",
                    "run",
                    "review",
                    "apply",
                    "deliver",
                    "doctor",
                    "completions",
                    "clforge",
                    "forge",
                ] {
                    assert!(
                        script.contains(expected),
                        "{shell:?} script missing '{expected}'"
                    );
                }
                for hidden in ["appcontainer-exec", "board-show", "global-stop-status"] {
                    assert!(
                        !script.contains(hidden),
                        "{shell:?} script unexpectedly exposed hidden command '{hidden}'"
                    );
                }
            }
        });
    }

    #[test]
    fn rejects_invalid_command_and_alias_identifiers() {
        for bad in ["", "foo bar", "forge;rm", "../forge", "a$b"] {
            assert!(validate_command_name(bad).is_err(), "{bad:?}");
        }
        on_large_stack(|| {
            let err = generate_completion_script(
                &CompletionsArgs {
                    shell: Shell::Bash,
                    command: None,
                    alias: Some("forge; echo pwn".into()),
                },
                "clatterforge",
            )
            .unwrap_err();
            let exit = err.downcast_ref::<ExitError>().unwrap();
            assert_eq!(exit.code, ExitCode::Usage);
        });
    }
}
