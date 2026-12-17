//! Daily-driver top-level CLI commands with TTY-aware, digest-bound confirmations (ADR 0019).

use crate::board::Preview;
use crate::cli::helpers::{self, CliContext, parse_review_comment};
use crate::cli::transport::{
    CreateWorkflowRequest, ExitCode, ExitError, ForgeClient, TransportKind,
};
use crate::cli_config::{self, ProfileMatch};
use crate::repository::{canonical, discover_checkout_root};
use crate::runner::StateSource;
use crate::store::ReviewComment;
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

#[derive(Args, Debug)]
pub struct InitArgs {
    /// Target project repository path (defaults to current Git checkout root or `.`)
    #[arg(long)]
    pub repo: Option<PathBuf>,
    #[arg(long)]
    pub name: Option<String>,
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long)]
    pub endpoint: Option<String>,
    #[arg(long)]
    pub verifier: Option<PathBuf>,
    #[arg(long = "verifier-arg")]
    pub verifier_args: Vec<String>,
    #[arg(long = "allowed-file")]
    pub allowed_files: Vec<String>,
    #[arg(long = "worker")]
    pub workers: Vec<String>,
    #[arg(long, default_value_t = false)]
    pub allow_test_edits: bool,
    #[arg(long, default_value_t = false)]
    pub yes: bool,
    #[arg(long, default_value_t = false)]
    pub low_spec: bool,
    #[arg(long, default_value_t = false)]
    pub probe_only: bool,
}

#[derive(Args, Debug)]
pub struct NewArgs {
    /// Objective describing the change to make
    pub objective: String,
    /// Acceptance criteria for verification and review
    #[arg(long = "accept", alias = "acceptance")]
    pub acceptance: String,
    /// Workflow profile name (auto-detected from current repository when omitted)
    #[arg(long)]
    pub profile: Option<String>,
    /// Allowed editable files (repeatable)
    #[arg(long = "file", alias = "allowed-file")]
    pub allowed_files: Vec<String>,
    #[arg(long)]
    pub auto_scope: bool,
    #[arg(long)]
    pub generation_timeout_ms: Option<u64>,
    #[arg(long)]
    pub generation_idle_timeout_ms: Option<u64>,
    #[arg(long)]
    pub verification_timeout_ms: Option<u64>,
    #[arg(long)]
    pub require_clean: Option<bool>,
    /// Human-review-only checklist item shown during review and never sent to workers (repeatable).
    #[arg(long = "human-check")]
    pub human_checks: Vec<String>,
}

#[derive(Args, Debug)]
pub struct StatusArgs {
    /// Filter to tasks for the repository in the current working directory
    #[arg(long)]
    pub here: bool,
    /// Show all tasks across all repositories (default)
    #[arg(long, conflicts_with = "here")]
    pub all: bool,
}

#[derive(Args, Debug)]
pub struct ShowArgs {
    pub task: String,
    #[arg(long)]
    pub no_preview: bool,
    #[arg(long)]
    pub preview_bytes: Option<usize>,
}

#[derive(Args, Debug)]
pub struct DiffArgs {
    pub task: String,
    #[arg(long)]
    pub full: bool,
}

#[derive(Args, Debug)]
pub struct LogsArgs {
    /// Optional task id/prefix for worker/verifier logs; omit to tail structured forge JSONL logs.
    pub task: Option<String>,
    #[arg(long, default_value_t = 50)]
    pub tail: usize,
    #[arg(long)]
    pub level: Option<String>,
    #[arg(long)]
    pub event: Option<String>,
    #[arg(long, default_value_t = false)]
    pub pretty: bool,
    #[arg(long, default_value = "all")]
    pub stream: String,
    #[arg(long)]
    pub full: bool,
    #[arg(long)]
    pub follow: bool,
}

#[derive(Args, Debug)]
pub struct ApproveArgs {
    pub task: String,
    #[arg(long)]
    pub revision: Option<u64>,
    #[arg(long)]
    pub digest: Option<String>,
}

#[derive(Args, Debug)]
pub struct RunArgs {
    pub task: String,
    #[arg(long)]
    pub revision: Option<u64>,
}

#[derive(Args, Debug)]
pub struct ReviewArgs {
    pub task: String,
    #[arg(long)]
    pub revision: Option<u64>,
    #[arg(long)]
    pub digest: Option<String>,
    #[arg(long, conflicts_with = "reject")]
    pub accept: bool,
    #[arg(long, conflicts_with = "accept")]
    pub reject: bool,
    #[arg(long = "comment", value_parser = parse_review_comment)]
    pub comments: Vec<ReviewComment>,
}

#[derive(Args, Debug)]
pub struct RetryArgs {
    pub task: String,
    #[arg(long)]
    pub revision: Option<u64>,
    #[arg(long)]
    pub reset: bool,
    #[arg(long)]
    pub from_step: Option<usize>,
    #[arg(long)]
    pub extra_steps: Option<usize>,
    #[arg(long)]
    pub guidance: Option<String>,
    #[arg(long)]
    pub run: bool,
}

#[derive(Args, Debug)]
pub struct CancelArgs {
    pub task: String,
    #[arg(long)]
    pub revision: Option<u64>,
}

#[derive(Args, Debug)]
pub struct ReconcileArgs {
    pub task: String,
    #[arg(long)]
    pub revision: Option<u64>,
}

#[derive(Args, Debug)]
pub struct ApplyArgs {
    #[command(subcommand)]
    pub subcommand: Option<ApplySubcmd>,
    pub task: Option<String>,
    #[arg(long)]
    pub revision: Option<u64>,
    #[arg(long)]
    pub digest: Option<String>,
    #[arg(long)]
    pub worktree: bool,
}

#[derive(Subcommand, Debug)]
pub enum ApplySubcmd {
    Prepare {
        task: String,
        #[arg(long)]
        worktree: bool,
    },
    Show {
        task: String,
    },
    Rollback {
        task: String,
        #[arg(long)]
        revision: Option<u64>,
        #[arg(long)]
        digest: Option<String>,
    },
}

#[derive(Args, Debug)]
pub struct DeliverArgs {
    #[command(subcommand)]
    pub command: DeliverCmd,
}

#[derive(Subcommand, Debug)]
pub enum DeliverCmd {
    Commit {
        task: String,
        #[arg(long)]
        digest: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        message_file: Option<PathBuf>,
    },
    Push {
        task: String,
        #[arg(long = "remote", id = "git_remote", default_value = "origin")]
        remote: String,
    },
    Pr {
        task: String,
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        ready: bool,
        #[arg(long, default_value = "gh")]
        gh: PathBuf,
    },
    Show {
        task: String,
    },
}

#[derive(Args, Debug)]
pub struct StopArgs {
    #[command(subcommand)]
    pub command: Option<StopSubcmd>,
    #[arg(long)]
    pub reason: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum StopSubcmd {
    Status,
}

#[derive(Args, Debug)]
pub struct ResumeArgs {
    #[arg(long)]
    pub reason: String,
}

fn is_interactive_tty(ctx: &CliContext) -> bool {
    !ctx.json && std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

fn confirm_tty_with(input: &mut dyn BufRead, output: &mut dyn Write, prompt: &str) -> Result<()> {
    write!(output, "{prompt} [y/N]: ")?;
    output.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let answer = line.trim().to_ascii_lowercase();
    if matches!(answer.as_str(), "y" | "yes") {
        Ok(())
    } else {
        Err(ExitError::new(ExitCode::Cancelled, "declined by operator").into())
    }
}

fn confirm_tty(prompt: &str) -> Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut locked_in = stdin.lock();
    let mut locked_out = stdout.lock();
    confirm_tty_with(&mut locked_in, &mut locked_out, prompt)
}

pub fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn resolve_explicit_rev_and_digest<'a>(
    revision: Option<u64>,
    digest: Option<&'a str>,
    interactive: bool,
    op_name: &str,
) -> Result<Option<(u64, &'a str)>> {
    match (revision, digest) {
        (Some(rev), Some(dig)) => Ok(Some((rev, dig))),
        (Some(_), None) | (None, Some(_)) => Err(ExitError::new(
            ExitCode::Usage,
            format!("{op_name} requires both --revision and --digest when either is specified"),
        )
        .into()),
        (None, None) => {
            if !interactive {
                return Err(ExitError::new(
                    ExitCode::Usage,
                    format!(
                        "non-interactive `{op_name}` requires explicit --revision and --digest"
                    ),
                )
                .into());
            }
            Ok(None)
        }
    }
}

pub fn handle_init(ctx: &CliContext, args: &InitArgs) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let repo = match &args.repo {
        Some(p) => p.clone(),
        None => discover_checkout_root(&cwd)?.unwrap_or(cwd),
    };
    helpers::run_onboard(
        ctx,
        &repo,
        args.name.as_deref(),
        args.model.as_deref(),
        args.endpoint.as_deref(),
        args.verifier.as_ref(),
        &args.verifier_args,
        &args.allowed_files,
        &args.workers,
        args.allow_test_edits,
        args.yes,
        args.low_spec,
        args.probe_only,
    )
}

pub fn handle_new(ctx: &CliContext, args: &NewArgs) -> Result<()> {
    let client = ctx.client()?;
    let profile = match &args.profile {
        Some(p) => p.clone(),
        None => {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            match crate::cli_config::match_profiles_for_cwd(&ctx.state, &cwd)? {
                crate::cli_config::ProfileMatch::Unique(p) => p.name,
                crate::cli_config::ProfileMatch::Ambiguous(list) => {
                    let names: Vec<_> = list.into_iter().map(|p| p.name).collect();
                    bail!(
                        "multiple workflow profiles match this repository ({}); pass --profile <name>",
                        names.join(", ")
                    );
                }
                crate::cli_config::ProfileMatch::None => {
                    bail!(
                        "no workflow profile matches the current directory; pass --profile <name> or run `{} init`",
                        ctx.invoked_name
                    );
                }
            }
        }
    };
    let human_review_checklist: Vec<crate::task_graph::HumanChecklistItem> = args
        .human_checks
        .iter()
        .map(|label| crate::task_graph::HumanChecklistItem {
            label: label.clone(),
            category: Some("human_review".into()),
            source: Some("operator".into()),
        })
        .collect();
    let detail = client.create_workflow(&CreateWorkflowRequest {
        profile,
        objective: args.objective.clone(),
        acceptance: args.acceptance.clone(),
        allowed_files: args.allowed_files.clone(),
        auto_scope: args.auto_scope,
        generation_timeout_ms: args.generation_timeout_ms,
        generation_idle_timeout_ms: args.generation_idle_timeout_ms,
        verification_timeout_ms: args.verification_timeout_ms,
        require_clean_checkout: args.require_clean,
        human_review_checklist,
    })?;
    if ctx.json {
        return ctx.printer.print_detail(&detail);
    }
    ctx.printer.print_detail(&detail)?;
    for warning in crate::task_graph::flag_unverifiable_acceptance(&args.acceptance) {
        eprintln!("Warning: {warning}");
    }
    println!(
        "\nNext: {} approve {}",
        ctx.invoked_name,
        short_id(&detail.id)
    );
    Ok(())
}

pub fn handle_status(ctx: &CliContext, args: &StatusArgs) -> Result<()> {
    let client = ctx.client()?;
    let mut rows = client.board()?;
    if args.here {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let root = discover_checkout_root(&cwd)?.context(
            "--here requires the current working directory to be inside a Git repository",
        )?;
        let mut filtered = Vec::new();
        for row in rows {
            let detail = client.detail(&row.id, None)?;
            let repo_path = Path::new(&detail.repository);
            let repo_canon = canonical(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
            if repo_canon == root {
                filtered.push(row);
            }
        }
        rows = filtered;
    }
    ctx.printer.print_board(&rows)
}

pub fn handle_show(ctx: &CliContext, args: &ShowArgs) -> Result<()> {
    let bytes = args
        .preview_bytes
        .or(ctx.config.preview_bytes)
        .unwrap_or(1024);
    helpers::run_board_show(ctx, &args.task, args.no_preview, bytes)
}

pub fn filter_previews_for_stream<'a>(previews: &'a [Preview], stream: &str) -> Vec<&'a Preview> {
    previews
        .iter()
        .filter(|preview| {
            let label = preview.label.to_ascii_lowercase();
            match stream {
                "stdout" => label.contains("stdout") && !label.contains("verif"),
                "stderr" => label.contains("stderr") && !label.contains("verif"),
                "verifier" => label.contains("verif"),
                _ => label != "diff",
            }
        })
        .collect()
}

pub fn handle_diff(ctx: &CliContext, args: &DiffArgs) -> Result<()> {
    let client = ctx.client()?;
    let bytes = if args.full { 256 * 1024 } else { 8 * 1024 };
    let detail = client.detail(&args.task, Some(bytes))?;
    let latest_attempt = detail.attempts.last();
    let diff_preview = latest_attempt.and_then(|attempt| {
        attempt
            .previews
            .iter()
            .find(|p| p.label == "diff")
            .or_else(|| attempt.previews.iter().find(|p| p.label.contains("diff")))
    });

    if ctx.json {
        return crate::cli::output::print_pretty_json(&serde_json::json!({
            "task_id": detail.id,
            "attempt": latest_attempt.map(|a| a.id.clone()),
            "status": detail.status,
            "evidence_digest": detail.evidence_digest,
            "truncated": diff_preview.is_some_and(|p| p.truncated),
            "total_bytes": diff_preview.map(|p| p.total_bytes).unwrap_or(0),
            "shown_bytes": diff_preview.map(|p| p.shown_bytes).unwrap_or(0),
            "diff": diff_preview.map(|p| p.text.clone()),
        }));
    }

    println!(
        "{} {}  status={}",
        ctx.printer.bold("diff"),
        short_id(&detail.id),
        detail.status
    );
    match diff_preview {
        Some(preview) => {
            if !preview.text.is_empty() {
                println!("{}", ctx.printer.format_diff(&preview.text));
            } else {
                println!("{}", ctx.printer.muted("(empty diff)"));
            }
            if preview.truncated {
                println!(
                    "{}",
                    ctx.printer.muted(&format!(
                        "[truncated: showing {} of {} bytes; pass --full for up to 256 KiB]",
                        preview.shown_bytes, preview.total_bytes
                    ))
                );
            }
        }
        None => {
            println!(
                "no diff recorded yet for {} (status: {})",
                short_id(&detail.id),
                detail.status
            );
        }
    }
    Ok(())
}

pub fn handle_logs(ctx: &CliContext, args: &LogsArgs) -> Result<()> {
    let Some(task) = &args.task else {
        return helpers::run_logs_tail(
            ctx,
            args.tail,
            args.level.as_deref(),
            args.event.as_deref(),
            args.pretty,
        );
    };

    let stream = args.stream.trim().to_ascii_lowercase();
    if !matches!(stream.as_str(), "all" | "stdout" | "stderr" | "verifier") {
        return Err(ExitError::new(
            ExitCode::Usage,
            format!(
                "unsupported --stream '{}'; expected all, stdout, stderr, or verifier",
                args.stream
            ),
        )
        .into());
    }
    if ctx.json && args.follow {
        return Err(
            ExitError::new(ExitCode::Usage, "--follow cannot be combined with --json").into(),
        );
    }

    let client = ctx.client()?;
    let bytes = if args.full { 256 * 1024 } else { 8 * 1024 };

    if ctx.json {
        let detail = client.detail(task, Some(bytes))?;
        let attempt = detail.attempts.last();
        let previews: Vec<Preview> = attempt
            .map(|a| {
                filter_previews_for_stream(&a.previews, &stream)
                    .into_iter()
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        return crate::cli::output::print_pretty_json(&serde_json::json!({
            "task_id": detail.id,
            "status": detail.status,
            "stream": stream,
            "attempt": attempt.map(|a| a.id.clone()),
            "previews": previews,
        }));
    }

    if args.follow {
        use std::io::{Read, Seek, SeekFrom};
        let mut seen_file: HashMap<(String, String), (u64, Vec<u8>)> = HashMap::new();
        let mut seen_preview: HashMap<(String, String), usize> = HashMap::new();
        let mut last_status: Option<String> = None;
        let mut printed_any = false;
        loop {
            let detail = client.detail(task, Some(bytes))?;
            if last_status.as_deref() != Some(detail.status.as_str()) {
                println!(
                    "{}",
                    ctx.printer.muted(&format!(
                        "[{}] status: {}",
                        short_id(&detail.id),
                        detail.status
                    ))
                );
                last_status = Some(detail.status.clone());
            }
            if let Some(attempt) = detail.attempts.last() {
                for preview in filter_previews_for_stream(&attempt.previews, &stream) {
                    let key = (attempt.id.clone(), preview.label.clone());
                    let path = Path::new(&preview.path);
                    if !client.is_http()
                        && !preview.path.is_empty()
                        && path.is_file()
                        && let Ok(mut file) = std::fs::File::open(path)
                    {
                        let entry = seen_file.entry(key.clone()).or_insert((0, Vec::new()));
                        if file.seek(SeekFrom::Start(entry.0)).is_ok() {
                            let mut raw = Vec::new();
                            if file.read_to_end(&mut raw).is_ok() && !raw.is_empty() {
                                if entry.0 == 0 && entry.1.is_empty() {
                                    println!(
                                        "{}",
                                        ctx.printer.bold(&format!(
                                            "== {} (attempt {}) ==",
                                            preview.label, attempt.id
                                        ))
                                    );
                                }
                                entry.0 += raw.len() as u64;
                                entry.1.extend_from_slice(&raw);
                                let (emit, rest) = drain_valid_utf8(&entry.1);
                                if !emit.is_empty() {
                                    print!("{emit}");
                                    let _ = std::io::stdout().flush();
                                    printed_any = true;
                                }
                                entry.1 = rest;
                            }
                        }
                        continue;
                    }
                    let prev_len = seen_preview.get(&key).copied().unwrap_or(0);
                    if preview.text.len() > prev_len {
                        if prev_len == 0 {
                            println!(
                                "{}",
                                ctx.printer.bold(&format!(
                                    "== {} (attempt {}) ==",
                                    preview.label, attempt.id
                                ))
                            );
                        }
                        let delta = slice_tail_from(&preview.text, prev_len);
                        print!("{delta}");
                        if !delta.ends_with('\n') {
                            println!();
                        }
                        let _ = std::io::stdout().flush();
                        seen_preview.insert(key, preview.text.len());
                        printed_any = true;
                    }
                }
            }
            if !is_active_task_status(&detail.status) {
                for ((_, _), (_, rem)) in seen_file.iter_mut() {
                    if !rem.is_empty() {
                        print!("{}", String::from_utf8_lossy(rem));
                        let _ = std::io::stdout().flush();
                        rem.clear();
                        printed_any = true;
                    }
                }
                if !printed_any {
                    println!(
                        "no logs matching stream '{}' for {} (status: {})",
                        stream,
                        short_id(&detail.id),
                        detail.status
                    );
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        return Ok(());
    }

    let detail = client.detail(task, Some(bytes))?;
    let Some(attempt) = detail.attempts.last() else {
        println!(
            "no attempts recorded yet for {} (status: {})",
            short_id(&detail.id),
            detail.status
        );
        return Ok(());
    };
    let matching = filter_previews_for_stream(&attempt.previews, &stream);
    if matching.is_empty() {
        println!(
            "no logs matching stream '{}' yet for {} (status: {})",
            stream,
            short_id(&detail.id),
            detail.status
        );
        return Ok(());
    }
    for preview in matching {
        println!(
            "{}",
            ctx.printer.bold(&format!(
                "== {} ({} / {} bytes) ==",
                preview.label, preview.shown_bytes, preview.total_bytes
            ))
        );
        if preview.text.is_empty() {
            println!("{}", ctx.printer.muted("(empty)"));
        } else {
            print!("{}", preview.text);
            if !preview.text.ends_with('\n') {
                println!();
            }
        }
        if preview.truncated {
            println!(
                "{}",
                ctx.printer
                    .muted("[truncated; pass --full for up to 256 KiB]")
            );
        }
    }
    Ok(())
}

fn is_active_task_status(status: &str) -> bool {
    matches!(
        status,
        "pending" | "assigned" | "preparing_workspace" | "generating" | "running" | "verifying"
    )
}

fn drain_valid_utf8(bytes: &[u8]) -> (String, Vec<u8>) {
    let mut out = String::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                out.push_str(valid);
                return (out, Vec::new());
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                if valid_up_to > 0 {
                    out.push_str(
                        std::str::from_utf8(&rest[..valid_up_to]).expect("valid utf-8 prefix"),
                    );
                }
                match err.error_len() {
                    Some(bad_len) => {
                        out.push('\u{FFFD}');
                        rest = &rest[valid_up_to + bad_len..];
                    }
                    None => {
                        return (out, rest[valid_up_to..].to_vec());
                    }
                }
            }
        }
    }
    (out, Vec::new())
}

fn slice_tail_from(text: &str, byte_offset: usize) -> &str {
    if byte_offset == 0 {
        return text;
    }
    if byte_offset >= text.len() {
        return "";
    }
    let mut idx = byte_offset;
    while idx < text.len() && !text.is_char_boundary(idx) {
        idx += 1;
    }
    &text[idx..]
}

pub fn handle_approve(ctx: &CliContext, args: &ApproveArgs) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let actor = ctx.resolve_actor(&cwd)?;
    let client = ctx.client()?;
    let interactive = is_interactive_tty(ctx);

    let (target_id, revision, digest) = match resolve_explicit_rev_and_digest(
        args.revision,
        args.digest.as_deref(),
        interactive,
        "approve",
    )? {
        Some((r, d)) => (args.task.clone(), r, d.to_string()),
        None => {
            let detail = client.detail(&args.task, None)?;
            println!(
                "Task:              {} ({})",
                short_id(&detail.id),
                detail.id
            );
            println!("Objective:         {}", detail.objective);
            println!("Repository:        {}", detail.repository);
            println!("Agent:             {}", detail.agent);
            println!("Allowed scope:     {}", detail.allowed_scope.join(", "));
            println!("Budget:            {}", detail.budget.join("; "));
            println!("Revision:          {}", detail.revision);
            println!("Assignment digest: {}", detail.assignment_digest);
            confirm_tty(&format!(
                "Approve assignment for {} at revision {}?",
                short_id(&detail.id),
                detail.revision
            ))?;
            (detail.id, detail.revision, detail.assignment_digest)
        }
    };

    let detail = client.approve(&target_id, revision, &digest, &actor)?;
    ctx.printer.print_detail(&detail)
}

pub fn handle_run(ctx: &CliContext, args: &RunArgs) -> Result<()> {
    let client = ctx.client()?;
    let (target_id, revision) = match args.revision {
        Some(rev) => (args.task.clone(), rev),
        None => {
            if !is_interactive_tty(ctx) {
                return Err(ExitError::new(
                    ExitCode::Usage,
                    "non-interactive `run` requires explicit --revision",
                )
                .into());
            }
            let detail = client.detail(&args.task, None)?;
            (detail.id, detail.revision)
        }
    };
    let stop_flag = Arc::new(AtomicBool::new(false));
    let progress_thread = if !ctx.json && std::io::stderr().is_terminal() {
        ctx.client_with_timeout(Duration::from_millis(1200))
            .ok()
            .map(|poll_client| {
                let stop = Arc::clone(&stop_flag);
                let poll_task_id = target_id.clone();
                let prefix = ctx.invoked_name.clone();
                std::thread::spawn(move || {
                    let mut last_status: Option<String> = None;
                    let mut seen: HashMap<String, usize> = HashMap::new();
                    while !stop.load(Ordering::Relaxed) {
                        if let Ok(detail) = poll_client.detail(&poll_task_id, Some(4096)) {
                            if last_status.as_deref() != Some(detail.status.as_str()) {
                                let _ = writeln!(
                                    std::io::stderr(),
                                    "[{prefix}] {} status: {}",
                                    short_id(&detail.id),
                                    detail.status
                                );
                                last_status = Some(detail.status.clone());
                            }
                            if let Some(attempt) = detail.attempts.last() {
                                for preview in attempt
                                    .previews
                                    .iter()
                                    .filter(|p| p.label.starts_with("live "))
                                {
                                    let prev = seen.get(&preview.label).copied().unwrap_or(0);
                                    if preview.text.len() > prev {
                                        let delta = slice_tail_from(&preview.text, prev);
                                        for line in delta.lines() {
                                            let _ = writeln!(
                                                std::io::stderr(),
                                                "[{}] {}",
                                                preview.label,
                                                line
                                            );
                                        }
                                        seen.insert(preview.label.clone(), preview.text.len());
                                    }
                                }
                            }
                        }
                        for _ in 0..10 {
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    }
                })
            })
    } else {
        None
    };

    let outcome_res = client.run(&target_id, revision);
    stop_flag.store(true, Ordering::Relaxed);
    if let Some(handle) = progress_thread {
        let _ = handle.join();
    }
    let outcome = outcome_res?;
    ctx.printer.print_detail(&outcome.detail)?;
    if !outcome.succeeded {
        return Err(ExitError::new(
            helpers::classify_run_exit_code(&outcome.detail),
            "attempt failed; inspect the recorded task and preserved workspace",
        )
        .into());
    }
    Ok(())
}

pub fn handle_review(ctx: &CliContext, args: &ReviewArgs) -> Result<()> {
    let accept = if args.accept {
        true
    } else if args.reject {
        false
    } else {
        return Err(ExitError::new(ExitCode::Usage, "specify --accept or --reject").into());
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let actor = ctx.resolve_actor(&cwd)?;
    let client = ctx.client()?;
    let interactive = is_interactive_tty(ctx);

    let (target_id, revision, digest) = match resolve_explicit_rev_and_digest(
        args.revision,
        args.digest.as_deref(),
        interactive,
        "review",
    )? {
        Some((r, d)) => (args.task.clone(), r, d.to_string()),
        None => {
            let detail = client.detail(&args.task, Some(4096))?;
            let evidence = detail.evidence_digest.clone().ok_or_else(|| {
                ExitError::new(
                    ExitCode::PreconditionRefused,
                    format!("task {} has no evidence_digest ready for review", detail.id),
                )
            })?;
            if let Some(conflict) = &detail.conflict {
                return Err(ExitError::new(
                    ExitCode::PreconditionRefused,
                    format!("cannot review due to repository drift: {conflict}"),
                )
                .into());
            }
            println!("{}", ctx.printer.format_detail(&detail));
            let verb = if accept { "ACCEPT" } else { "REJECT" };
            confirm_tty(&format!(
                "{verb} candidate for {} at revision {} (evidence {})?",
                short_id(&detail.id),
                detail.revision,
                short_id(&evidence)
            ))?;
            (detail.id, detail.revision, evidence)
        }
    };

    let detail = client.review_with_comments(
        &target_id,
        revision,
        &digest,
        &actor,
        accept,
        args.comments.clone(),
    )?;
    ctx.printer.print_detail(&detail)
}

pub fn handle_retry(ctx: &CliContext, args: &RetryArgs) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let actor = ctx.resolve_actor(&cwd)?;
    let client = ctx.client()?;
    let (target_id, revision) = match args.revision {
        Some(rev) => (args.task.clone(), rev),
        None => {
            if !is_interactive_tty(ctx) {
                return Err(ExitError::new(
                    ExitCode::Usage,
                    "non-interactive `retry` requires explicit --revision",
                )
                .into());
            }
            let detail = client.detail(&args.task, None)?;
            (detail.id, detail.revision)
        }
    };
    let retried = client.retry(
        &target_id,
        revision,
        &actor,
        args.reset,
        args.from_step,
        args.extra_steps,
        args.guidance.clone(),
    )?;
    if args.run {
        let outcome = match client.run(&retried.id, retried.revision) {
            Ok(outcome) => outcome,
            Err(err) => {
                eprintln!(
                    "[{}] retried {} at revision {}, but immediate run failed:",
                    ctx.invoked_name, retried.id, retried.revision
                );
                return Err(err);
            }
        };
        ctx.printer.print_detail(&outcome.detail)?;
        if !outcome.succeeded {
            return Err(ExitError::new(
                helpers::classify_run_exit_code(&outcome.detail),
                "attempt failed; inspect the recorded task and preserved workspace",
            )
            .into());
        }
    } else {
        ctx.printer.print_detail(&retried)?;
    }
    Ok(())
}

pub fn handle_cancel(ctx: &CliContext, args: &CancelArgs) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let client = ctx.client()?;
    let (target_id, revision) = match args.revision {
        Some(rev) => (args.task.clone(), rev),
        None => {
            if !is_interactive_tty(ctx) {
                return Err(ExitError::new(
                    ExitCode::Usage,
                    "non-interactive `cancel` requires explicit --revision",
                )
                .into());
            }
            let detail = client.detail(&args.task, None)?;
            confirm_tty(&format!(
                "Cancel task {} (status {}, revision {})?",
                short_id(&detail.id),
                detail.status,
                detail.revision
            ))?;
            (detail.id, detail.revision)
        }
    };
    let by = match &ctx.by {
        Some(b) => Some(b.clone()),
        None => ctx.resolve_actor(&cwd).ok(),
    };
    let detail = client.cancel(&target_id, revision, by.as_deref())?;
    ctx.printer.print_detail(&detail)
}

pub fn handle_reconcile(ctx: &CliContext, args: &ReconcileArgs) -> Result<()> {
    let client = ctx.client()?;
    let (target_id, revision) = match args.revision {
        Some(rev) => (args.task.clone(), rev),
        None => {
            if !is_interactive_tty(ctx) {
                return Err(ExitError::new(
                    ExitCode::Usage,
                    "non-interactive `reconcile` requires explicit --revision",
                )
                .into());
            }
            let detail = client.detail(&args.task, None)?;
            confirm_tty(&format!(
                "Mark interrupted task {} (revision {}) as unknown?",
                short_id(&detail.id),
                detail.revision
            ))?;
            (detail.id, detail.revision)
        }
    };
    let detail = client.reconcile(&target_id, revision)?;
    ctx.printer.print_detail(&detail)
}

pub fn handle_apply(ctx: &CliContext, args: &ApplyArgs) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let client = ctx.client()?;
    match &args.subcommand {
        Some(ApplySubcmd::Prepare { task, worktree }) => {
            let actor = ctx.resolve_actor(&cwd)?;
            let target = if *worktree {
                crate::integration::IntegrationTarget::Worktree
            } else {
                crate::integration::IntegrationTarget::Checkout
            };
            let detail = client.prepare_integration(task, &actor, target)?;
            ctx.printer.print_detail(&detail)
        }
        Some(ApplySubcmd::Show { task }) => {
            let detail = client.detail(task, None)?;
            crate::cli::output::print_pretty_json(&detail.integration)
        }
        Some(ApplySubcmd::Rollback {
            task,
            revision,
            digest,
        }) => {
            let actor = ctx.resolve_actor(&cwd)?;
            let (target_id, rev, dig) = match resolve_explicit_rev_and_digest(
                *revision,
                digest.as_deref(),
                is_interactive_tty(ctx),
                "apply rollback",
            )? {
                Some((r, d)) => (task.clone(), r, d.to_string()),
                None => {
                    let detail = client.detail(task, None)?;
                    let record = detail.integration.as_ref().ok_or_else(|| {
                        ExitError::new(
                            ExitCode::PreconditionRefused,
                            "task has no integration record to roll back",
                        )
                    })?;
                    confirm_tty(&format!(
                        "Roll back applied integration for {} (revision {}, plan {})?",
                        short_id(&detail.id),
                        record.revision,
                        short_id(&record.plan_digest)
                    ))?;
                    (detail.id, record.revision, record.plan_digest.clone())
                }
            };
            let d = client.integrate(&target_id, rev, &dig, &actor, true)?;
            ctx.printer.print_detail(&d)?;
            ensure!(
                d.integration
                    .as_ref()
                    .is_some_and(|r| r.status == "rolled_back"),
                "source integration needs attention; inspect its recorded state"
            );
            Ok(())
        }
        None => {
            let task = args
                .task
                .as_deref()
                .ok_or_else(|| ExitError::new(ExitCode::Usage, "missing <TASK> for apply"))?;
            let actor = ctx.resolve_actor(&cwd)?;
            let interactive = is_interactive_tty(ctx);
            let requested_target = if args.worktree {
                crate::integration::IntegrationTarget::Worktree
            } else {
                crate::integration::IntegrationTarget::Checkout
            };
            let (target_id, rev, dig) = match resolve_explicit_rev_and_digest(
                args.revision,
                args.digest.as_deref(),
                interactive,
                "apply",
            )? {
                Some((r, d)) => (task.to_string(), r, d.to_string()),
                None => {
                    let detail = client.detail(task, None)?;
                    let prepared_detail = match &detail.integration {
                        Some(rec) if rec.status == "prepared" && rec.target == requested_target => {
                            detail
                        }
                        _ => client.prepare_integration(&detail.id, &actor, requested_target)?,
                    };
                    let rec = prepared_detail.integration.as_ref().ok_or_else(|| {
                        ExitError::new(
                            ExitCode::PreconditionRefused,
                            "no integration plan prepared",
                        )
                    })?;
                    println!(
                        "Integration plan for {} ({:?}): {} file(s)",
                        short_id(&prepared_detail.id),
                        rec.target,
                        rec.files.len()
                    );
                    for f in &rec.files {
                        println!("  - {}", f.path);
                    }
                    println!("Plan revision: {}", rec.revision);
                    println!("Plan digest:   {}", rec.plan_digest);
                    confirm_tty(&format!(
                        "Apply unstaged diff for {} at plan revision {}?",
                        short_id(&prepared_detail.id),
                        rec.revision
                    ))?;
                    (prepared_detail.id, rec.revision, rec.plan_digest.clone())
                }
            };
            let d = client.integrate(&target_id, rev, &dig, &actor, false)?;
            ctx.printer.print_detail(&d)?;
            ensure!(
                d.integration
                    .as_ref()
                    .is_some_and(|r| r.status == "applied"),
                "source integration needs attention; inspect its recorded state"
            );
            Ok(())
        }
    }
}

pub fn handle_deliver(ctx: &CliContext, args: &DeliverArgs) -> Result<()> {
    ctx.ensure_local("deliver")?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match &args.command {
        DeliverCmd::Commit {
            task,
            digest,
            branch,
            message_file,
        } => {
            let actor = ctx.resolve_actor(&cwd)?;
            let (target_id, ev_digest) = match digest.as_deref() {
                Some(d) => (task.clone(), d.to_string()),
                None => {
                    if !is_interactive_tty(ctx) {
                        return Err(ExitError::new(
                            ExitCode::Usage,
                            "non-interactive `deliver commit` requires explicit --digest",
                        )
                        .into());
                    }
                    let detail = ForgeClient::local_only(ctx.state.clone()).detail(task, None)?;
                    ensure!(
                        detail.accepted == Some(true),
                        "task {} must be accepted before delivery",
                        detail.id
                    );
                    let ev = detail
                        .evidence_digest
                        .clone()
                        .context("missing evidence_digest")?;
                    println!(
                        "Deliver commit for {} (branch: {})",
                        short_id(&detail.id),
                        branch.as_deref().unwrap_or("<default>")
                    );
                    println!("Evidence digest: {ev}");
                    confirm_tty(&format!(
                        "Create delivery commit for {} bound to evidence {}?",
                        short_id(&detail.id),
                        short_id(&ev)
                    ))?;
                    (detail.id, ev)
                }
            };
            let mut ctx = ctx.clone();
            ctx.by = Some(actor);
            helpers::run_deliver_commit(
                &ctx,
                &target_id,
                &ev_digest,
                branch.as_deref(),
                message_file.as_ref(),
            )
        }
        DeliverCmd::Push { task, remote } => {
            let actor = ctx.resolve_actor(&cwd)?;
            let mut ctx = ctx.clone();
            ctx.by = Some(actor);
            helpers::run_deliver_push(&ctx, task, remote)
        }
        DeliverCmd::Pr {
            task,
            base,
            ready,
            gh,
        } => {
            let actor = ctx.resolve_actor(&cwd)?;
            let mut ctx = ctx.clone();
            ctx.by = Some(actor);
            helpers::run_deliver_pr(&ctx, task, base.as_deref(), *ready, gh)
        }
        DeliverCmd::Show { task } => helpers::run_deliver_show(ctx, task),
    }
}

pub fn handle_stop(ctx: &CliContext, args: &StopArgs) -> Result<()> {
    match &args.command {
        Some(StopSubcmd::Status) => helpers::run_global_stop_status(ctx),
        None => {
            let reason = args
                .reason
                .as_deref()
                .context("--reason is required (or use `stop status`)")?;
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let actor = ctx.resolve_actor(&cwd)?;
            let mut ctx = ctx.clone();
            ctx.by = Some(actor);
            helpers::run_global_stop(&ctx, reason)
        }
    }
}

pub fn handle_resume(ctx: &CliContext, args: &ResumeArgs) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let actor = ctx.resolve_actor(&cwd)?;
    let mut ctx = ctx.clone();
    ctx.by = Some(actor);
    helpers::run_global_resume(&ctx, &args.reason)
}

#[derive(Debug, Serialize)]
pub struct DoctorReport {
    pub command: String,
    pub version: &'static str,
    pub state: DoctorStateInfo,
    pub config: DoctorConfigInfo,
    pub actor: DoctorActorInfo,
    pub transport: DoctorTransportInfo,
    pub git: DoctorGitInfo,
    pub repo_matches: DoctorRepoMatches,
    pub providers: Vec<DoctorProviderInfo>,
    pub sandbox: DoctorSandboxInfo,
}

#[derive(Debug, Serialize)]
pub struct DoctorStateInfo {
    pub path: PathBuf,
    pub source: StateSource,
    pub exists: bool,
    pub database_initialized: bool,
}

#[derive(Debug, Serialize)]
pub struct DoctorConfigInfo {
    pub path: PathBuf,
    pub exists: bool,
}

#[derive(Debug, Serialize)]
pub struct DoctorActorInfo {
    pub configured: bool,
    pub name: Option<String>,
    pub source: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DoctorTransportInfo {
    pub mode: String,
    pub url: Option<String>,
    pub serve_token_present: bool,
    pub server_reachable: bool,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DoctorGitInfo {
    pub available: bool,
    pub version: Option<String>,
    pub cwd_repo: Option<PathBuf>,
    pub branch: Option<String>,
    pub dirty: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct DoctorRepoMatches {
    pub profiles: Vec<String>,
    pub presets: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct DoctorProviderInfo {
    pub id: String,
    pub name: String,
    pub available: bool,
    pub authenticated: bool,
    pub dispatchable: bool,
    pub version: Option<String>,
    pub details: String,
}

#[derive(Debug, Serialize)]
pub struct DoctorSandboxInfo {
    pub docker_available: bool,
    pub docker_version: Option<String>,
    pub appcontainer_supported: bool,
}

fn probe_command_version(program: &str, arg: &str) -> (bool, Option<String>) {
    let mut cmd = std::process::Command::new(program);
    cmd.arg(arg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let ver = String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            (true, ver)
        }
        _ => (false, None),
    }
}

/// Collects a strictly read-only diagnostic report without creating or mutating state.
pub fn collect_doctor_report(ctx: &CliContext, cwd: &Path) -> DoctorReport {
    let config_path = cli_config::resolve_config_path(&ctx.state);
    let actor = match cli_config::resolve_actor(ctx.by.as_deref(), &ctx.config, cwd) {
        Ok(resolved) => DoctorActorInfo {
            configured: true,
            name: Some(resolved.name),
            source: Some(format!("{:?}", resolved.source)),
            error: None,
        },
        Err(err) => DoctorActorInfo {
            configured: false,
            name: None,
            source: None,
            error: Some(format!("{err:#}")),
        },
    };

    let serve_token_present = ctx.state.join("serve-token").is_file();
    let transport = match ctx.client() {
        Ok(client) => match client.kind() {
            TransportKind::Local => DoctorTransportInfo {
                mode: "local".into(),
                url: None,
                serve_token_present,
                server_reachable: false,
                error: None,
            },
            TransportKind::Http { base_url } => DoctorTransportInfo {
                mode: "http".into(),
                url: Some(base_url),
                serve_token_present,
                server_reachable: client.health().unwrap_or(false),
                error: None,
            },
        },
        Err(err) => DoctorTransportInfo {
            mode: "error".into(),
            url: ctx.url.clone(),
            serve_token_present,
            server_reachable: false,
            error: Some(format!("{err:#}")),
        },
    };

    let (git_available, git_version) = probe_command_version("git", "--version");
    let repo_ctx = cli_config::detect_repo_context(cwd).ok().flatten();
    let (repo_branch, repo_dirty) = match repo_ctx.as_ref() {
        Some(ctx_repo) => {
            let mut b_cmd = std::process::Command::new("git");
            b_cmd
                .arg("-C")
                .arg(&ctx_repo.checkout)
                .args(["rev-parse", "--abbrev-ref", "HEAD"]);
            let mut s_cmd = std::process::Command::new("git");
            s_cmd
                .arg("-C")
                .arg(&ctx_repo.checkout)
                .args(["status", "--porcelain"]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                b_cmd.creation_flags(0x0800_0000);
                s_cmd.creation_flags(0x0800_0000);
            }
            let branch = b_cmd.output().ok().and_then(|out| {
                out.status
                    .success()
                    .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
                    .filter(|s| !s.is_empty())
            });
            let dirty = s_cmd.output().ok().and_then(|out| {
                out.status
                    .success()
                    .then(|| !String::from_utf8_lossy(&out.stdout).trim().is_empty())
            });
            (branch, dirty)
        }
        None => (None, None),
    };
    let db_initialized = ctx.state.join("state.sqlite").is_file();

    let (profiles, presets) = if db_initialized {
        let matched_profiles = match cli_config::match_profiles_for_cwd(&ctx.state, cwd) {
            Ok(ProfileMatch::Unique(p)) => vec![p.name],
            Ok(ProfileMatch::Ambiguous(list)) => list.into_iter().map(|p| p.name).collect(),
            _ => Vec::new(),
        };
        let matched_presets = cli_config::match_presets_for_cwd(&ctx.state, cwd)
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.name)
            .collect();
        (matched_profiles, matched_presets)
    } else {
        (Vec::new(), Vec::new())
    };

    let cli_candidates = [
        ("ollama", "Ollama", "ollama", "--version"),
        ("grok", "Grok CLI", "grok", "--version"),
        ("cursor", "Cursor Agent", "cursor-agent", "--version"),
        ("codex", "OpenAI Codex CLI", "codex", "--version"),
        ("agy", "Antigravity CLI", "agy", "--version"),
        ("claude", "Claude Code CLI", "claude", "--version"),
    ];
    let providers = cli_candidates
        .into_iter()
        .map(|(id, name, bin, arg)| {
            let (available, version) = probe_command_version(bin, arg);
            let details = if available {
                format!("{bin} executable found on PATH (auth state not inspected)")
            } else {
                format!("{bin} not found on PATH")
            };
            DoctorProviderInfo {
                id: id.into(),
                name: name.into(),
                available,
                authenticated: false,
                dispatchable: available,
                version,
                details,
            }
        })
        .collect();

    let (docker_available, docker_version) = probe_command_version("docker", "--version");

    DoctorReport {
        command: ctx.invoked_name.clone(),
        version: env!("CARGO_PKG_VERSION"),
        state: DoctorStateInfo {
            path: ctx.state.clone(),
            source: ctx.state_source,
            exists: ctx.state.exists(),
            database_initialized: db_initialized,
        },
        config: DoctorConfigInfo {
            path: config_path.clone(),
            exists: config_path.is_file(),
        },
        actor,
        transport,
        git: DoctorGitInfo {
            available: git_available,
            version: git_version,
            cwd_repo: repo_ctx.as_ref().map(|r| r.checkout.clone()),
            branch: repo_branch,
            dirty: repo_dirty,
        },
        repo_matches: DoctorRepoMatches { profiles, presets },
        providers,
        sandbox: DoctorSandboxInfo {
            docker_available,
            docker_version,
            appcontainer_supported: cfg!(windows),
        },
    }
}

pub fn handle_doctor(ctx: &CliContext) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let report = collect_doctor_report(ctx, &cwd);
    if ctx.json {
        return crate::cli::output::print_pretty_json(&report);
    }

    let ok_tag = ctx.printer.teal("[ok]  ");
    let warn_tag = ctx.printer.orange("[warn]");
    let info_tag = ctx.printer.muted("[info]");

    println!("{} {}", ctx.printer.bold(&report.command), report.version);
    println!(
        "{ok_tag} state:     {} (source: {:?}, exists: {}, db: {})",
        report.state.path.display(),
        report.state.source,
        report.state.exists,
        report.state.database_initialized
    );
    println!(
        "{} config:    {} ({})",
        if report.config.exists {
            &ok_tag
        } else {
            &info_tag
        },
        report.config.path.display(),
        if report.config.exists {
            "loaded"
        } else {
            "not created; using defaults"
        }
    );
    println!(
        "{} actor:     {}",
        if report.actor.configured {
            &ok_tag
        } else {
            &warn_tag
        },
        match (&report.actor.name, &report.actor.source) {
            (Some(name), Some(source)) => format!("{name} (source: {source})"),
            _ => report
                .actor
                .error
                .clone()
                .unwrap_or_else(|| "not configured".into()),
        }
    );
    println!(
        "{} transport: {} {}",
        if report.transport.error.is_none() {
            &ok_tag
        } else {
            &warn_tag
        },
        report.transport.mode,
        report
            .transport
            .url
            .as_deref()
            .unwrap_or("(direct local state)")
    );
    println!(
        "{} git:       {} {}",
        if report.git.available {
            &ok_tag
        } else {
            &warn_tag
        },
        report.git.version.as_deref().unwrap_or("not found"),
        report
            .git
            .cwd_repo
            .as_ref()
            .map(|r| format!(
                "| repo: {} (branch: {}, dirty: {})",
                r.display(),
                report.git.branch.as_deref().unwrap_or("HEAD"),
                report.git.dirty.unwrap_or(false)
            ))
            .unwrap_or_else(|| "| cwd is outside a Git repo".into())
    );
    if !report.repo_matches.profiles.is_empty() || !report.repo_matches.presets.is_empty() {
        println!(
            "{ok_tag} matches:   profiles=[{}] presets=[{}]",
            report.repo_matches.profiles.join(", "),
            report.repo_matches.presets.join(", ")
        );
    }
    println!(
        "{info_tag} sandbox:   docker={} ({}), appcontainer={}",
        report.sandbox.docker_available,
        report
            .sandbox
            .docker_version
            .as_deref()
            .unwrap_or("unavailable"),
        report.sandbox.appcontainer_supported
    );
    println!("{}", ctx.printer.bold("providers:"));
    for p in &report.providers {
        let tag = if p.available && p.dispatchable {
            &ok_tag
        } else if p.available {
            &warn_tag
        } else {
            &info_tag
        };
        println!(
            "  {tag} {:8} available={:<5} {}",
            p.id,
            p.available,
            p.version.as_deref().unwrap_or(&p.details)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn non_interactive_guards_reject_missing_revision_or_digest() {
        let err = resolve_explicit_rev_and_digest(None, None, false, "approve").unwrap_err();
        let exit = err.downcast_ref::<ExitError>().unwrap();
        assert_eq!(exit.code, ExitCode::Usage);

        let partial = resolve_explicit_rev_and_digest(Some(1), None, true, "approve").unwrap_err();
        assert_eq!(
            partial.downcast_ref::<ExitError>().unwrap().code,
            ExitCode::Usage
        );

        let both = resolve_explicit_rev_and_digest(Some(2), Some("abc"), false, "approve")
            .unwrap()
            .unwrap();
        assert_eq!(both, (2, "abc"));
    }

    #[test]
    fn confirm_tty_accepts_yes_and_declines_empty_or_no_with_exit_130() {
        let mut out = Vec::new();
        let mut yes_in = Cursor::new(b"y\n");
        assert!(confirm_tty_with(&mut yes_in, &mut out, "Proceed").is_ok());

        let mut no_in = Cursor::new(b"\n");
        let err = confirm_tty_with(&mut no_in, &mut out, "Proceed").unwrap_err();
        assert_eq!(
            err.downcast_ref::<ExitError>().unwrap().code,
            ExitCode::Cancelled
        );
    }

    #[test]
    fn filter_previews_for_stream_separates_streams() {
        let previews = vec![
            Preview {
                label: "diff".into(),
                path: "diff.patch".into(),
                shown_bytes: 10,
                total_bytes: 10,
                truncated: false,
                text: "+hello".into(),
            },
            Preview {
                label: "live execution stdout".into(),
                path: "stdout.part".into(),
                shown_bytes: 5,
                total_bytes: 5,
                truncated: false,
                text: "out".into(),
            },
            Preview {
                label: "live execution stderr".into(),
                path: "stderr.part".into(),
                shown_bytes: 5,
                total_bytes: 5,
                truncated: false,
                text: "err".into(),
            },
            Preview {
                label: "verifier stdout".into(),
                path: "v_out.part".into(),
                shown_bytes: 4,
                total_bytes: 4,
                truncated: false,
                text: "ok".into(),
            },
            Preview {
                label: "live verify stdout".into(),
                path: "lv_out.part".into(),
                shown_bytes: 4,
                total_bytes: 4,
                truncated: false,
                text: "lv".into(),
            },
        ];

        assert_eq!(
            filter_previews_for_stream(&previews, "stdout")
                .iter()
                .map(|p| p.label.as_str())
                .collect::<Vec<_>>(),
            vec!["live execution stdout"]
        );
        assert_eq!(
            filter_previews_for_stream(&previews, "stderr")
                .iter()
                .map(|p| p.label.as_str())
                .collect::<Vec<_>>(),
            vec!["live execution stderr"]
        );
        assert_eq!(
            filter_previews_for_stream(&previews, "verifier")
                .iter()
                .map(|p| p.label.as_str())
                .collect::<Vec<_>>(),
            vec!["verifier stdout", "live verify stdout"]
        );
        assert_eq!(filter_previews_for_stream(&previews, "all").len(), 4);
    }

    #[test]
    fn drain_valid_utf8_preserves_incomplete_multibyte_sequences() {
        let mut pending = vec![b'a', 0xC3];
        let (first, rest) = drain_valid_utf8(&pending);
        assert_eq!(first, "a");
        assert_eq!(rest, vec![0xC3]);

        pending = rest;
        pending.push(0xA9);
        pending.push(b'b');
        let (second, rest2) = drain_valid_utf8(&pending);
        assert_eq!(second, "éb");
        assert!(rest2.is_empty());
    }

    #[test]
    fn doctor_report_is_read_only_for_missing_state_dir() {
        let temp = tempfile::tempdir().unwrap();
        let missing_state = temp.path().join("never-created-state");
        let ctx = CliContext {
            invoked_name: "clforge".into(),
            state: missing_state.clone(),
            state_source: StateSource::Flag,
            url: None,
            remote: None,
            local: false,
            by: Some("alice".into()),
            json: true,
            no_color: true,
            config: crate::cli_config::CliConfig::default(),
            printer: crate::cli::output::Printer {
                json: true,
                color: false,
            },
        };
        let report = collect_doctor_report(&ctx, temp.path());
        assert!(!missing_state.exists(), "doctor must not create state dir");
        assert!(!report.state.exists);
        assert!(!report.state.database_initialized);
        assert_eq!(report.actor.name.as_deref(), Some("alice"));
        assert!(!report.providers.is_empty());
    }
}
