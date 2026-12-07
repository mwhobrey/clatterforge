//! Daily-driver top-level CLI commands (initial modularization in #93; expanded in #95/#96).

use crate::cli::helpers::{self, CliContext, parse_review_comment};
use crate::store::ReviewComment;
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use std::path::PathBuf;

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

pub fn handle_init(ctx: &CliContext, args: &InitArgs) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let repo = match &args.repo {
        Some(p) => p.clone(),
        None => crate::repository::discover_checkout_root(&cwd)?.unwrap_or(cwd),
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
    let detail = client.create_workflow(&crate::cli::transport::CreateWorkflowRequest {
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
    ctx.printer.print_detail(&detail)
}

pub fn handle_status(ctx: &CliContext, _args: &StatusArgs) -> Result<()> {
    helpers::run_board(ctx)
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
    let revision = args
        .revision
        .context("--revision is required (interactive confirmation arrives in #95)")?;
    let digest = args
        .digest
        .as_deref()
        .context("--digest is required (interactive confirmation arrives in #95)")?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let actor = ctx.resolve_actor(&cwd)?;
    let detail = ctx
        .client()?
        .approve(&args.task, revision, digest, &actor)?;
    ctx.printer.print_detail(&detail)
}

pub fn handle_run(ctx: &CliContext, args: &RunArgs) -> Result<()> {
    let revision = args
        .revision
        .context("--revision is required (interactive run arrives in #95)")?;
    helpers::run_board_run(ctx, &args.task, revision)
}

pub fn handle_review(ctx: &CliContext, args: &ReviewArgs) -> Result<()> {
    let accept = if args.accept {
        true
    } else if args.reject {
        false
    } else {
        bail!("specify --accept or --reject")
    };
    let revision = args
        .revision
        .context("--revision is required (interactive review arrives in #95)")?;
    let digest = args
        .digest
        .as_deref()
        .context("--digest is required (interactive review arrives in #95)")?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let actor = ctx.resolve_actor(&cwd)?;
    let detail = ctx.client()?.review_with_comments(
        &args.task,
        revision,
        digest,
        &actor,
        accept,
        args.comments.clone(),
    )?;
    ctx.printer.print_detail(&detail)
}

pub fn handle_retry(ctx: &CliContext, args: &RetryArgs) -> Result<()> {
    let revision = args.revision.context("--revision is required")?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let actor = ctx.resolve_actor(&cwd)?;
    let client = ctx.client()?;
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
            return Err(crate::cli::transport::ExitError::new(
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
    let revision = args.revision.context("--revision is required")?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let by = match &ctx.by {
        Some(b) => Some(b.clone()),
        None => ctx.resolve_actor(&cwd).ok(),
    };
    let detail = ctx.client()?.cancel(&args.task, revision, by.as_deref())?;
    ctx.printer.print_detail(&detail)
}

pub fn handle_reconcile(ctx: &CliContext, args: &ReconcileArgs) -> Result<()> {
    let revision = args.revision.context("--revision is required")?;
    helpers::run_board_reconcile(ctx, &args.task, revision)
}

pub fn handle_apply(ctx: &CliContext, args: &ApplyArgs) -> Result<()> {
    match &args.subcommand {
        Some(ApplySubcmd::Prepare { task, worktree }) => {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let actor = ctx.resolve_actor(&cwd)?;
            let mut ctx = ctx.clone();
            ctx.by = Some(actor);
            helpers::run_integration_prepare(&ctx, task, *worktree)
        }
        Some(ApplySubcmd::Show { task }) => helpers::run_integration_show(ctx, task),
        Some(ApplySubcmd::Rollback {
            task,
            revision,
            digest,
        }) => {
            let revision = revision.context("--revision is required")?;
            let digest = digest.as_deref().context("--digest is required")?;
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let actor = ctx.resolve_actor(&cwd)?;
            let mut ctx = ctx.clone();
            ctx.by = Some(actor);
            helpers::run_integration_apply_or_rollback(&ctx, task, revision, digest, true)
        }
        None => {
            let task = args.task.as_deref().context("missing <TASK> for apply")?;
            let revision = args.revision.context("--revision is required")?;
            let digest = args.digest.as_deref().context("--digest is required")?;
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let actor = ctx.resolve_actor(&cwd)?;
            let mut ctx = ctx.clone();
            ctx.by = Some(actor);
            helpers::run_integration_apply_or_rollback(&ctx, task, revision, digest, false)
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
            let digest = digest.as_deref().context("--digest is required")?;
            let actor = ctx.resolve_actor(&cwd)?;
            let mut ctx = ctx.clone();
            ctx.by = Some(actor);
            helpers::run_deliver_commit(
                &ctx,
                task,
                digest,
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
