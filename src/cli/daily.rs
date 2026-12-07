//! Daily-driver top-level CLI commands with TTY-aware, digest-bound confirmations (ADR 0019).

use crate::cli::helpers::{self, CliContext, parse_review_comment};
use crate::cli::transport::{CreateWorkflowRequest, ExitCode, ExitError, ForgeClient};
use crate::repository::{canonical, discover_checkout_root};
use crate::store::ReviewComment;
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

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
    #[arg(long, default_value_t = 1024)]
    pub preview_bytes: usize,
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
        #[arg(long, default_value = "origin")]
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
    })?;
    if ctx.json {
        return ctx.printer.print_detail(&detail);
    }
    ctx.printer.print_detail(&detail)?;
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
            if let Ok(detail) = client.detail(&row.id, None) {
                let repo_path = Path::new(&detail.repository);
                let repo_canon = canonical(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
                if repo_canon == root {
                    filtered.push(row);
                }
            }
        }
        rows = filtered;
    }
    ctx.printer.print_board(&rows)
}

pub fn handle_show(ctx: &CliContext, args: &ShowArgs) -> Result<()> {
    helpers::run_board_show(ctx, &args.task, args.no_preview, args.preview_bytes)
}

pub fn handle_diff(ctx: &CliContext, args: &DiffArgs) -> Result<()> {
    let bytes = if args.full { 256 * 1024 } else { 8 * 1024 };
    helpers::run_board_show(ctx, &args.task, false, bytes)
}

pub fn handle_logs(ctx: &CliContext, args: &LogsArgs) -> Result<()> {
    if let Some(task) = &args.task {
        let bytes = if args.full { 256 * 1024 } else { 8 * 1024 };
        return helpers::run_board_show(ctx, task, false, bytes);
    }
    helpers::run_logs_tail(
        ctx,
        args.tail,
        args.level.as_deref(),
        args.event.as_deref(),
        args.pretty,
    )
}

pub fn handle_approve(ctx: &CliContext, args: &ApproveArgs) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let actor = ctx.resolve_actor(&cwd)?;
    let client = ctx.client()?;
    let interactive = is_interactive_tty(ctx);

    let (revision, digest) = match resolve_explicit_rev_and_digest(
        args.revision,
        args.digest.as_deref(),
        interactive,
        "approve",
    )? {
        Some((r, d)) => (r, d.to_string()),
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
            (detail.revision, detail.assignment_digest)
        }
    };

    let detail = client.approve(&args.task, revision, &digest, &actor)?;
    ctx.printer.print_detail(&detail)
}

pub fn handle_run(ctx: &CliContext, args: &RunArgs) -> Result<()> {
    let client = ctx.client()?;
    let revision = match args.revision {
        Some(rev) => rev,
        None => {
            if !is_interactive_tty(ctx) {
                return Err(ExitError::new(
                    ExitCode::Usage,
                    "non-interactive `run` requires explicit --revision",
                )
                .into());
            }
            let detail = client.detail(&args.task, None)?;
            detail.revision
        }
    };
    let outcome = client.run(&args.task, revision)?;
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

    let (revision, digest) = match resolve_explicit_rev_and_digest(
        args.revision,
        args.digest.as_deref(),
        interactive,
        "review",
    )? {
        Some((r, d)) => (r, d.to_string()),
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
            (detail.revision, evidence)
        }
    };

    let detail = client.review_with_comments(
        &args.task,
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
    let revision = match args.revision {
        Some(rev) => rev,
        None => {
            if !is_interactive_tty(ctx) {
                return Err(ExitError::new(
                    ExitCode::Usage,
                    "non-interactive `retry` requires explicit --revision",
                )
                .into());
            }
            client.detail(&args.task, None)?.revision
        }
    };
    let retried = client.retry(
        &args.task,
        revision,
        &actor,
        args.reset,
        args.from_step,
        args.extra_steps,
        args.guidance.clone(),
    )?;
    if args.run {
        let outcome = client.run(&retried.id, retried.revision)?;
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
    let revision = match args.revision {
        Some(rev) => rev,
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
            detail.revision
        }
    };
    let by = match &ctx.by {
        Some(b) => Some(b.clone()),
        None => ctx.resolve_actor(&cwd).ok(),
    };
    let detail = client.cancel(&args.task, revision, by.as_deref())?;
    ctx.printer.print_detail(&detail)
}

pub fn handle_reconcile(ctx: &CliContext, args: &ReconcileArgs) -> Result<()> {
    let client = ctx.client()?;
    let revision = match args.revision {
        Some(rev) => rev,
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
            detail.revision
        }
    };
    let detail = client.reconcile(&args.task, revision)?;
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
            let (rev, dig) = match resolve_explicit_rev_and_digest(
                *revision,
                digest.as_deref(),
                is_interactive_tty(ctx),
                "apply rollback",
            )? {
                Some((r, d)) => (r, d.to_string()),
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
                    (record.revision, record.plan_digest.clone())
                }
            };
            let d = client.integrate(task, rev, &dig, &actor, true)?;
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
            let (rev, dig) = match resolve_explicit_rev_and_digest(
                args.revision,
                args.digest.as_deref(),
                interactive,
                "apply",
            )? {
                Some((r, d)) => (r, d.to_string()),
                None => {
                    let detail = client.detail(task, None)?;
                    let prepared_detail = match &detail.integration {
                        Some(rec) if rec.status == "prepared" => detail,
                        _ => {
                            let target = if args.worktree {
                                crate::integration::IntegrationTarget::Worktree
                            } else {
                                crate::integration::IntegrationTarget::Checkout
                            };
                            client.prepare_integration(task, &actor, target)?
                        }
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
                    (rec.revision, rec.plan_digest.clone())
                }
            };
            let d = client.integrate(task, rev, &dig, &actor, false)?;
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
            let ev_digest = match digest.as_deref() {
                Some(d) => d.to_string(),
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
                    ev
                }
            };
            let mut ctx = ctx.clone();
            ctx.by = Some(actor);
            helpers::run_deliver_commit(
                &ctx,
                task,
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

pub fn handle_doctor(ctx: &CliContext) -> Result<()> {
    let client = ctx.client()?;
    let summary = serde_json::json!({
        "command": ctx.invoked_name,
        "version": env!("CARGO_PKG_VERSION"),
        "state_dir": ctx.state,
        "transport": format!("{:?}", client.kind()),
    });
    if ctx.json {
        return crate::cli::output::print_pretty_json(&summary);
    }
    println!("{} {}", ctx.invoked_name, env!("CARGO_PKG_VERSION"));
    println!("state: {}", ctx.state.display());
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
}
