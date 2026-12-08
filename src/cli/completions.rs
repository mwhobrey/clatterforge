//! Shell completion generation and opt-in alias helpers (ADR 0019, Issue #97).

use crate::cli::build_command;
use crate::cli::transport::{ExitCode, ExitError};
use anyhow::Result;
use clap::{Command, ValueEnum};
use std::collections::{BTreeMap, BTreeSet};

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
struct CommandNode {
    path: Vec<String>,
    name: String,
    about: String,
    flags: Vec<String>,
    subcommands: Vec<CommandNode>,
}

#[derive(Debug, Clone)]
struct CommandSchema {
    root_only_flags: Vec<String>,
    global_flags: Vec<String>,
    root_value_flags: Vec<String>,
    commands: Vec<CommandNode>,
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

fn collect_node(cmd: &Command, prefix: &[String]) -> Vec<CommandNode> {
    let mut out = Vec::new();
    for sub in cmd.get_subcommands() {
        if sub.is_hide_set() || sub.get_name() == "help" {
            continue;
        }
        let mut path = prefix.to_vec();
        path.push(sub.get_name().to_string());
        let subcommands = collect_node(sub, &path);
        out.push(CommandNode {
            name: sub.get_name().to_string(),
            about: extract_about(sub),
            flags: collect_flags(sub),
            subcommands,
            path,
        });
    }
    out
}

fn collect_schema(cmd: &Command) -> CommandSchema {
    let mut root_only = BTreeSet::new();
    let mut global = BTreeSet::new();
    let mut value_flags = BTreeSet::new();
    global.insert("--help".to_string());

    for arg in cmd.get_arguments() {
        if arg.is_hide_set() {
            continue;
        }
        let takes_val = arg.get_num_args().is_some_and(|r| r.takes_values());
        let target_set = if arg.is_global_set() {
            &mut global
        } else {
            &mut root_only
        };
        if let Some(long) = arg.get_long() {
            let f = format!("--{long}");
            target_set.insert(f.clone());
            if takes_val {
                value_flags.insert(f);
            }
        }
        if let Some(short) = arg.get_short() {
            let f = format!("-{short}");
            target_set.insert(f.clone());
            if takes_val {
                value_flags.insert(f);
            }
        }
    }

    CommandSchema {
        root_only_flags: root_only.into_iter().collect(),
        global_flags: global.into_iter().collect(),
        root_value_flags: value_flags.into_iter().collect(),
        commands: collect_node(cmd, &[]),
    }
}

fn flatten_nodes<'a>(nodes: &'a [CommandNode], out: &mut Vec<&'a CommandNode>) {
    for node in nodes {
        out.push(node);
        flatten_nodes(&node.subcommands, out);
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
    let mut all_nodes = Vec::new();
    flatten_nodes(&schema.commands, &mut all_nodes);

    let top_words: Vec<&str> = schema.commands.iter().map(|c| c.name.as_str()).collect();
    let value_globals = schema.root_value_flags.join(" ");

    let mut out = String::new();
    out.push_str(&format!("# Bash completion for {target}\n"));
    out.push_str(&format!("{fn_name}() {{\n"));
    out.push_str("    local cur i word skip_next path\n");
    out.push_str("    cur=\"${COMP_WORDS[COMP_CWORD]}\"\n");
    out.push_str("    skip_next=0\n");
    out.push_str("    path=\"\"\n");
    out.push_str("    for ((i=1; i<COMP_CWORD; i++)); do\n");
    out.push_str("        word=\"${COMP_WORDS[i]}\"\n");
    out.push_str("        if [[ $skip_next -eq 1 ]]; then\n");
    out.push_str("            skip_next=0\n");
    out.push_str("            continue\n");
    out.push_str("        fi\n");
    out.push_str(&format!(
        "        case \" {value_globals} \" in\n            *\" $word \"*) skip_next=1; continue ;;\n        esac\n"
    ));
    out.push_str("        case \"$word\" in\n");
    out.push_str("            --*=*|-*) continue ;;\n");
    out.push_str("        esac\n");
    out.push_str("        case \"$path:$word\" in\n");
    let top_patterns: Vec<String> = top_words.iter().map(|w| format!("\"\":{w}")).collect();
    out.push_str(&format!(
        "            {}) path=\"$word\" ;;\n",
        top_patterns.join("|")
    ));
    for node in &all_nodes {
        if !node.subcommands.is_empty() {
            let key = node.path.join("/");
            let patterns: Vec<String> = node
                .subcommands
                .iter()
                .map(|c| format!("\"{key}\":{}", c.name))
                .collect();
            out.push_str(&format!(
                "            {}) path=\"$path/$word\" ;;\n",
                patterns.join("|")
            ));
        }
    }
    out.push_str("        esac\n");
    out.push_str("    done\n\n");

    out.push_str("    case \"$path\" in\n");
    out.push_str("        \"\")\n");
    out.push_str(&format!(
        "            COMPREPLY=($(compgen -W \"{} {} {}\" -- \"$cur\"))\n",
        top_words.join(" "),
        schema.root_only_flags.join(" "),
        schema.global_flags.join(" ")
    ));
    out.push_str("            ;;\n");
    for node in &all_nodes {
        let key = node.path.join("/");
        let children: Vec<&str> = node.subcommands.iter().map(|s| s.name.as_str()).collect();
        out.push_str(&format!("        \"{key}\")\n"));
        out.push_str(&format!(
            "            COMPREPLY=($(compgen -W \"{} {} {}\" -- \"$cur\"))\n",
            children.join(" "),
            node.flags.join(" "),
            schema.global_flags.join(" ")
        ));
        out.push_str("            ;;\n");
    }
    out.push_str("        *)\n");
    out.push_str(&format!(
        "            COMPREPLY=($(compgen -W \"{}\" -- \"$cur\"))\n",
        schema.global_flags.join(" ")
    ));
    out.push_str("            ;;\n");
    out.push_str("    esac\n");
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
    let mut all_nodes = Vec::new();
    flatten_nodes(&schema.commands, &mut all_nodes);
    let top_words: Vec<&str> = schema.commands.iter().map(|c| c.name.as_str()).collect();
    let mut header_cmds = vec![target.to_string()];
    if let Some(a) = alias {
        header_cmds.push(a.to_string());
    }
    let value_globals = schema.root_value_flags.join("|");
    let root_and_global_quoted: Vec<String> = schema
        .root_only_flags
        .iter()
        .chain(schema.global_flags.iter())
        .map(|f| format!("'{f}'"))
        .collect();
    let global_quoted: Vec<String> = schema
        .global_flags
        .iter()
        .map(|f| format!("'{f}'"))
        .collect();

    let mut out = String::new();
    out.push_str(&format!("#compdef {}\n\n", header_cmds.join(" ")));
    out.push_str(&format!("{fn_name}() {{\n"));
    out.push_str("    local -a commands subcommands flags\n");
    out.push_str("    local cur=\"${words[CURRENT]}\" cmd_path=\"\" skip_next=0 i word\n");
    out.push_str("    for ((i = 2; i < CURRENT; i++)); do\n");
    out.push_str("        word=\"${words[i]}\"\n");
    out.push_str("        if (( skip_next )); then\n");
    out.push_str("            skip_next=0\n");
    out.push_str("            continue\n");
    out.push_str("        fi\n");
    if !value_globals.is_empty() {
        out.push_str(&format!("        case \"$word\" in\n            {value_globals}) skip_next=1; continue ;;\n        esac\n"));
    }
    out.push_str("        case \"$word\" in\n            --*=*|-*) continue ;;\n        esac\n");
    out.push_str("        case \"$cmd_path:$word\" in\n");
    let top_patterns: Vec<String> = top_words.iter().map(|w| format!("\"\":{w}")).collect();
    out.push_str(&format!(
        "            {}) cmd_path=\"$word\" ;;\n",
        top_patterns.join("|")
    ));
    for node in &all_nodes {
        if !node.subcommands.is_empty() {
            let key = node.path.join("/");
            let patterns: Vec<String> = node
                .subcommands
                .iter()
                .map(|c| format!("\"{key}\":{}", c.name))
                .collect();
            out.push_str(&format!(
                "            {}) cmd_path=\"$cmd_path/$word\" ;;\n",
                patterns.join("|")
            ));
        }
    }
    out.push_str("        esac\n");
    out.push_str("    done\n\n");

    out.push_str("    case \"$cmd_path\" in\n");
    out.push_str("        \"\")\n");
    out.push_str("            if [[ \"$cur\" == -* ]]; then\n");
    out.push_str(&format!(
        "                flags=({})\n",
        root_and_global_quoted.join(" ")
    ));
    out.push_str("                compadd -- $flags\n");
    out.push_str("                return\n");
    out.push_str("            fi\n");
    out.push_str("            commands=(\n");
    for top in &schema.commands {
        let desc = escape_single_quoted(&top.about);
        out.push_str(&format!("                '{}:{}'\n", top.name, desc));
    }
    out.push_str("            )\n");
    out.push_str("            _describe -t commands 'command' commands\n");
    out.push_str("            ;;\n");

    for node in &all_nodes {
        let key = node.path.join("/");
        out.push_str(&format!("        \"{key}\")\n"));
        if !node.subcommands.is_empty() {
            out.push_str("            if [[ \"$cur\" != -* ]]; then\n");
            out.push_str("                subcommands=(\n");
            for child in &node.subcommands {
                let desc = escape_single_quoted(&child.about);
                out.push_str(&format!("                    '{}:{}'\n", child.name, desc));
            }
            out.push_str("                )\n");
            out.push_str("                _describe -t subcommands 'subcommand' subcommands\n");
            out.push_str("                return\n");
            out.push_str("            fi\n");
        }
        let all_flags: Vec<String> = node
            .flags
            .iter()
            .chain(schema.global_flags.iter())
            .map(|f| format!("'{f}'"))
            .collect();
        out.push_str(&format!("            flags=({})\n", all_flags.join(" ")));
        out.push_str("            compadd -- $flags\n");
        out.push_str("            ;;\n");
    }
    out.push_str("        *)\n");
    out.push_str(&format!(
        "            flags=({})\n",
        global_quoted.join(" ")
    ));
    out.push_str("            compadd -- $flags\n");
    out.push_str("            ;;\n");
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

fn emit_fish_node(out: &mut String, target: &str, node: &CommandNode, ancestors: &[String]) {
    let cond = if ancestors.is_empty() {
        "__fish_use_subcommand".to_string()
    } else {
        let seen_parts: Vec<String> = ancestors
            .iter()
            .map(|a| format!("__fish_seen_subcommand_from {a}"))
            .collect();
        if node.subcommands.is_empty() {
            seen_parts.join("; and ")
        } else {
            let child_names: Vec<&str> = node.subcommands.iter().map(|c| c.name.as_str()).collect();
            format!(
                "{}; and not __fish_seen_subcommand_from {}",
                seen_parts.join("; and "),
                child_names.join(" ")
            )
        }
    };
    let desc = escape_fish(&node.about);
    out.push_str(&format!(
        "complete -c {target} -f -n '{cond}' -a {} -d '{}'\n",
        node.name, desc
    ));

    let self_seen: Vec<String> = node
        .path
        .iter()
        .map(|p| format!("__fish_seen_subcommand_from {p}"))
        .collect();
    let flag_cond = if node.subcommands.is_empty() {
        self_seen.join("; and ")
    } else {
        let child_names: Vec<&str> = node.subcommands.iter().map(|c| c.name.as_str()).collect();
        format!(
            "{}; and not __fish_seen_subcommand_from {}",
            self_seen.join("; and "),
            child_names.join(" ")
        )
    };
    for flag in &node.flags {
        if let Some(long) = flag.strip_prefix("--") {
            out.push_str(&format!(
                "complete -c {target} -n '{flag_cond}' -l {long}\n"
            ));
        }
    }

    for child in &node.subcommands {
        emit_fish_node(out, target, child, &node.path);
    }
}

fn generate_fish(schema: &CommandSchema, target: &str, alias: Option<&str>) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Fish completion for {target}\n"));
    out.push_str(&format!("complete -c {target} -e\n\n"));

    for flag in &schema.root_only_flags {
        if let Some(long) = flag.strip_prefix("--") {
            out.push_str(&format!(
                "complete -c {target} -n '__fish_use_subcommand' -l {long}\n"
            ));
        } else if let Some(short) = flag.strip_prefix('-') {
            out.push_str(&format!(
                "complete -c {target} -n '__fish_use_subcommand' -s {short}\n"
            ));
        }
    }
    for flag in &schema.global_flags {
        if let Some(long) = flag.strip_prefix("--") {
            out.push_str(&format!("complete -c {target} -l {long}\n"));
        } else if let Some(short) = flag.strip_prefix('-') {
            out.push_str(&format!("complete -c {target} -s {short}\n"));
        }
    }
    out.push('\n');

    for top in &schema.commands {
        emit_fish_node(&mut out, target, top, &[]);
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
    let mut all_nodes = Vec::new();
    flatten_nodes(&schema.commands, &mut all_nodes);

    let mut subcommands_by_path: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut flags_by_path: BTreeMap<String, Vec<String>> = BTreeMap::new();
    subcommands_by_path.insert(
        "".to_string(),
        schema.commands.iter().map(|c| c.name.clone()).collect(),
    );

    for node in &all_nodes {
        let key = node.path.join("/");
        if !node.subcommands.is_empty() {
            subcommands_by_path.insert(
                key.clone(),
                node.subcommands.iter().map(|c| c.name.clone()).collect(),
            );
        }
        flags_by_path.insert(key, node.flags.clone());
    }

    let mut out = String::new();
    out.push_str(&format!("# PowerShell completion for {target}\n"));
    out.push_str("$__clatterforgeCompleter = {\n");
    out.push_str("    param($wordToComplete, $commandAst, $cursorPosition)\n");
    out.push_str("    $valueGlobals = @(\n");
    for vg in &schema.root_value_flags {
        out.push_str(&format!("        '{}'\n", escape_powershell(vg)));
    }
    out.push_str("    )\n");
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
    for (path, children) in &subcommands_by_path {
        let vals: Vec<String> = children
            .iter()
            .map(|c| format!("'{}'", escape_powershell(c)))
            .collect();
        out.push_str(&format!(
            "        '{}' = @({})\n",
            escape_powershell(path),
            vals.join(", ")
        ));
    }
    out.push_str("    }\n");

    out.push_str("    $flagsByCmd = @{\n");
    let root_only_list: Vec<String> = schema
        .root_only_flags
        .iter()
        .map(|f| format!("'{}'", escape_powershell(f)))
        .collect();
    let global_list: Vec<String> = schema
        .global_flags
        .iter()
        .map(|f| format!("'{}'", escape_powershell(f)))
        .collect();
    out.push_str(&format!(
        "        '__root_only__' = @({})\n",
        root_only_list.join(", ")
    ));
    out.push_str(&format!(
        "        '__global__' = @({})\n",
        global_list.join(", ")
    ));
    for (path, flags) in &flags_by_path {
        let quoted: Vec<String> = flags
            .iter()
            .map(|f| format!("'{}'", escape_powershell(f)))
            .collect();
        out.push_str(&format!(
            "        '{}' = @({})\n",
            escape_powershell(path),
            quoted.join(", ")
        ));
    }
    out.push_str("    }\n\n");

    out.push_str("    $cmdPath = ''\n");
    out.push_str("    $skipNext = $false\n");
    out.push_str("    $sawOperand = $false\n");
    out.push_str("    $elems = $commandAst.CommandElements\n");
    out.push_str("    for ($i = 1; $i -lt $elems.Count; $i++) {\n");
    out.push_str("        $text = $elems[$i].ToString()\n");
    out.push_str(
        "        if ($text -eq $wordToComplete -and $i -eq ($elems.Count - 1)) { continue }\n",
    );
    out.push_str("        if ($skipNext) { $skipNext = $false; continue }\n");
    out.push_str("        if ($valueGlobals -contains $text) { $skipNext = $true; continue }\n");
    out.push_str("        if ($text.StartsWith('-')) { continue }\n");
    out.push_str("        if (-not $sawOperand -and $subcommands.ContainsKey($cmdPath) -and ($subcommands[$cmdPath] -contains $text)) {\n");
    out.push_str("            $cmdPath = if ($cmdPath) { \"$cmdPath/$text\" } else { $text }\n");
    out.push_str("        } else {\n");
    out.push_str("            $sawOperand = $true\n");
    out.push_str("        }\n");
    out.push_str("    }\n\n");

    out.push_str("    if ($wordToComplete.StartsWith('-')) {\n");
    out.push_str("        $candidates = @() + $flagsByCmd['__global__']\n");
    out.push_str("        if (-not $cmdPath) {\n");
    out.push_str("            $candidates += $flagsByCmd['__root_only__']\n");
    out.push_str("        } elseif ($flagsByCmd.ContainsKey($cmdPath)) {\n");
    out.push_str("            $candidates += $flagsByCmd[$cmdPath]\n");
    out.push_str("        }\n");
    out.push_str("        $candidates | Sort-Object -Unique | Where-Object { $_ -like \"$wordToComplete*\" } | ForEach-Object {\n");
    out.push_str("            [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterName', $_)\n");
    out.push_str("        }\n");
    out.push_str("        return\n");
    out.push_str("    }\n");
    out.push_str("    if (-not $cmdPath) {\n");
    out.push_str("        $topCommands | Where-Object { $_.Name -like \"$wordToComplete*\" } | ForEach-Object {\n");
    out.push_str("            [System.Management.Automation.CompletionResult]::new($_.Name, $_.Name, 'Command', $_.Tooltip)\n");
    out.push_str("        }\n");
    out.push_str("        return\n");
    out.push_str("    }\n");
    out.push_str("    if (-not $sawOperand -and $subcommands.ContainsKey($cmdPath)) {\n");
    out.push_str("        $subcommands[$cmdPath] | Where-Object { $_ -like \"$wordToComplete*\" } | ForEach-Object {\n");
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

    let mut cmd = build_command(target);
    cmd.build();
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
                let state_token = if matches!(shell, Shell::Fish) {
                    "-l state"
                } else {
                    "--state"
                };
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
                    "task",
                    "plan",
                    "export",
                    "import",
                    "clforge",
                    "forge",
                    state_token,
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
                if matches!(shell, Shell::Fish) {
                    assert!(
                        script.contains("complete -c clforge -n '__fish_use_subcommand' -l remote"),
                        "root-only --remote must be guarded with __fish_use_subcommand"
                    );
                } else {
                    assert!(
                        !script.contains("'__global__' = @(")
                            || !script
                                .lines()
                                .find(|l| l.contains("'__global__'"))
                                .is_some_and(|l| l.contains("--remote")),
                        "PowerShell __global__ must not include root-only --remote"
                    );
                }
            }
        });
    }

    #[test]
    fn root_value_flags_include_inferred_global_options_after_build() {
        on_large_stack(|| {
            let mut cmd = build_command("clforge");
            cmd.build();
            let schema = collect_schema(&cmd);
            for expected in [
                "--state",
                "--url",
                "--remote",
                "--by",
                "--log-level",
                "--log-file",
            ] {
                assert!(
                    schema.root_value_flags.iter().any(|f| f == expected),
                    "root_value_flags missing {expected}: {:?}",
                    schema.root_value_flags
                );
            }
            for boolean_flag in ["--local", "--json", "--no-color"] {
                assert!(
                    !schema.root_value_flags.iter().any(|f| f == boolean_flag),
                    "boolean flag {boolean_flag} must not appear in root_value_flags"
                );
            }

            for shell in [Shell::Bash, Shell::Zsh, Shell::Powershell] {
                let script = generate_completion_script(
                    &CompletionsArgs {
                        shell,
                        command: Some("clforge".into()),
                        alias: None,
                    },
                    "clforge",
                )
                .unwrap();
                assert!(
                    script.contains("--state"),
                    "{shell:?} script must include --state in value-skip list"
                );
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
