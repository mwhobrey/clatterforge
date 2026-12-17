//! Modular CLI parser, command dispatch, and entrypoint for `clatterforge`, `clforge`, and `clatter`.

pub mod completions;
pub mod daily;
pub mod groups;
pub mod helpers;
pub mod legacy;
pub mod output;
pub mod transport;

use crate::{
    cli::{
        completions::CompletionsArgs,
        daily::{
            ApplyArgs, ApproveArgs, CancelArgs, DeliverArgs, DiffArgs, InitArgs, LogsArgs, NewArgs,
            ReconcileArgs, ResumeArgs, RetryArgs, ReviewArgs, RunArgs, ShowArgs, StatusArgs,
            StopArgs,
        },
        groups::{
            AgentletArgs, CouncilArgs, GrantArgs, HostArgs, InferenceArgs, LeaseArgs, PolicyArgs,
            PresetArgs, ProfileArgs, RaceArgs, SessionArgs, SparkArgs, StoreArgs, TaskArgs,
        },
        helpers::CliContext,
        legacy::LegacyCommands,
        output::Printer,
        transport::ExitError,
    },
    cli_config::{CliConfig, resolve_config_path},
    logging::{self, LogConfig, LogLevel, error_fields},
    runner::resolve_state,
};
use anyhow::{Context, Result};
use clap::{Command, CommandFactory, FromArgMatches, Parser, Subcommand};
use std::path::{Path, PathBuf};

#[derive(Parser, Debug)]
#[command(
    version,
    about = "Clatterforge (CF // SYSTEMS) — Control the chaos: deterministic agent orchestration, multi-tier CLI routing, and verified execution"
)]
pub struct Cli {
    /// State directory override (defaults to CLATTERFORGE_STATE, portable/existing state, or the per-user state folder).
    #[arg(long = "state", value_name = "STATE", global = true)]
    pub state: Option<PathBuf>,
    /// Explicit HTTP endpoint for a running `clatterforge serve` instance (never falls back locally).
    #[arg(long, value_name = "URL", global = true)]
    pub url: Option<String>,
    /// Named remote forge profile from `cli.toml` (never falls back locally).
    /// Pass before the subcommand so `deliver push --remote <git-remote>` stays unambiguous.
    #[arg(
        long = "remote",
        alias = "forge-remote",
        id = "forge_remote",
        value_name = "PROFILE",
        conflicts_with = "local"
    )]
    pub remote: Option<String>,
    /// Force direct local state access even when a local `clatterforge serve` instance is running.
    #[arg(long, global = true, conflicts_with = "url")]
    pub local: bool,
    /// Operator identity recorded on approvals, reviews, cancellations, applications, and deliveries.
    #[arg(long, value_name = "ACTOR", global = true)]
    pub by: Option<String>,
    /// Emit machine-readable JSON on stdout.
    #[arg(long, global = true)]
    pub json: bool,
    /// Disable terminal ANSI colors (also honors NO_COLOR).
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Structured JSON log level (error, warn, info, debug, trace).
    /// Overrides CLATTERFORGE_LOG / CONDUCTOR_LOG / RUST_LOG.
    #[arg(long, global = true)]
    pub log_level: Option<String>,
    /// Optional path for rotating JSONL log output (defaults to <state>/logs/clatterforge.jsonl
    /// for server commands; overrides CLATTERFORGE_LOG_FILE).
    #[arg(long, global = true)]
    pub log_file: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    // --- Daily-driver commands ---
    /// Inspect the repository in the current directory and initialize a workflow profile.
    Init(InitArgs),
    /// Create a new workflow task from the current repository's profile.
    New(NewArgs),
    /// Show the cross-engine task board.
    #[command(alias = "ls")]
    Status(StatusArgs),
    /// Show detailed status, scope, digests, and previews for a task.
    Show(ShowArgs),
    /// View the candidate diff for a task.
    Diff(DiffArgs),
    /// View structured forge logs (no argument) or worker/verifier logs for a task.
    Logs(LogsArgs),
    /// Approve a task's pending assignment digest.
    Approve(ApproveArgs),
    /// Execute an approved task or workflow under supervision.
    Run(RunArgs),
    /// Record human review acceptance or rejection bound to evidence.
    Review(ReviewArgs),
    /// Retry, resume, or repair a failed, rejected, cancelled, or interrupted task.
    Retry(RetryArgs),
    /// Cancel an active or pending task through its supervised stop.
    Cancel(CancelArgs),
    /// Mark an interrupted task whose owning process is confirmed dead as unknown.
    Reconcile(ReconcileArgs),
    /// Prepare, inspect, apply, or roll back source integration for an accepted task.
    Apply(ApplyArgs),
    /// Deliver an accepted candidate as a commit, pushed branch, or pull request.
    Deliver(DeliverArgs),
    /// Engage or inspect the global emergency stop switch.
    Stop(StopArgs),
    /// Clear the global emergency stop switch without replaying cancelled work.
    Resume(ResumeArgs),
    /// Inspect Git, repository, state, server, provider CLI, and sandbox readiness.
    Doctor,
    /// Generate shell completions and optional personal alias snippets.
    Completions(CompletionsArgs),

    // --- Top-level host servers kept for sidecar/tunnel/MCP compatibility ---
    /// Run the authenticated HTTP service for the desktop/web UI and hybrid CLI.
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        bind: std::net::IpAddr,
        #[arg(long, default_value_t = 8787)]
        port: u16,
        #[arg(long)]
        ui_assets: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        rotate_token: bool,
        #[arg(long, default_value_t = false)]
        allow_insecure_lan: bool,
    },
    /// Run the loopback Spark reverse-proxy gateway.
    #[command(name = "edge-gateway")]
    EdgeGateway {
        #[arg(long, default_value_t = 8789)]
        port: u16,
        #[arg(long)]
        upstream: String,
        #[arg(long, default_value_t = 15_000)]
        timeout_ms: u64,
    },
    /// Run the local MCP (Model Context Protocol) adapter over stdio.
    #[command(name = "mcp-serve")]
    McpServe,

    // --- Grouped management subcommands ---
    /// Manage task dependencies, cleanup, plans, and sandbox level requests.
    Task(TaskArgs),
    /// Manage workflow profiles.
    Profile(ProfileArgs),
    /// Manage approved agent presets.
    Preset(PresetArgs),
    /// Import and bind reusable specialist agentlets.
    Agentlet(AgentletArgs),
    /// Run and pick best-of-N parallel races.
    Race(RaceArgs),
    /// Run read-only multi-model adversarial councils.
    Council(CouncilArgs),
    /// Inspect and acknowledge repository leases.
    Lease(LeaseArgs),
    /// Manage standing autonomy policies and Hold My Beer dispatch.
    Policy(PolicyArgs),
    /// Manage standing MCP authorization grants.
    Grant(GrantArgs),
    /// Enroll and manage Spark edge clients.
    #[command(alias = "enrollment")]
    Spark(SparkArgs),
    /// List and revoke paired-device web sessions.
    Session(SessionArgs),
    /// Manage direct local-inference jobs and capability registries.
    Inference(InferenceArgs),
    /// Host services, UI server, MCP server, and routing analytics.
    Host(HostArgs),

    // --- Hidden v0.1 single-engine Store plumbing ---
    #[command(hide = true)]
    Store(StoreArgs),

    // --- Hidden internal worker/sandbox trampolines ---
    #[command(name = "__fixture-worker", hide = true)]
    FixtureWorker {
        spec: PathBuf,
        token: String,
        #[arg(long)]
        verify: bool,
    },
    #[command(name = "__fixture-descendant", hide = true)]
    FixtureDescendant { spec: PathBuf, token: String },
    #[command(name = "__provider-launcher", hide = true)]
    ProviderLauncher { spec: PathBuf, token: String },
    #[command(name = "__local-agent-worker", hide = true)]
    LocalAgentWorker {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    #[command(name = "appcontainer-exec", hide = true)]
    AppcontainerExec {
        #[arg(long)]
        spec: String,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },

    // --- Hidden flat legacy aliases ---
    #[command(flatten)]
    Legacy(LegacyCommands),
}

pub fn invoked_command_name() -> String {
    let raw = std::env::args_os()
        .next()
        .and_then(|s| {
            Path::new(&s)
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_ascii_lowercase())
        })
        .unwrap_or_default();
    match raw.as_str() {
        "clforge" => "clforge".to_string(),
        "clatter" => "clatter".to_string(),
        _ => "clatterforge".to_string(),
    }
}

pub fn build_command(invoked_name: &str) -> Command {
    let name: &'static str = match invoked_name {
        "clforge" => "clforge",
        "clatter" => "clatter",
        _ => "clatterforge",
    };
    Cli::command().name(name).bin_name(name)
}

pub fn main_entry() {
    let result = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(run)
        .map_err(anyhow::Error::from)
        .and_then(|handle| {
            handle
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("worker thread panicked")))
        });
    if let Err(ref err) = result {
        logging::emit(
            LogLevel::Error,
            "cli",
            "command failed",
            Some(error_fields(err)),
        );
        let code = err
            .downcast_ref::<ExitError>()
            .map(|e| e.code as i32)
            .unwrap_or(1);
        eprintln!("Error: {err:#}");
        std::process::exit(code);
    }
}

fn is_server_command(command: &Commands) -> bool {
    matches!(
        command,
        Commands::Serve { .. }
            | Commands::EdgeGateway { .. }
            | Commands::McpServe
            | Commands::Host(HostArgs {
                command: groups::HostCmd::Serve { .. }
                    | groups::HostCmd::UiServe { .. }
                    | groups::HostCmd::EdgeGateway { .. }
                    | groups::HostCmd::McpServe,
            })
            | Commands::Legacy(LegacyCommands::UiServe { .. })
    )
}

fn configure_logging(cli: &Cli, state: &Path) -> Result<()> {
    let default_level = if is_server_command(&cli.command) {
        LogLevel::Info
    } else {
        LogLevel::Warn
    };
    let level = match cli.log_level.as_deref() {
        Some(raw) => LogLevel::parse(raw)?,
        None => LogLevel::from_env(default_level),
    };
    let file = if matches!(cli.command, Commands::Doctor) {
        None
    } else {
        cli.log_file
            .clone()
            .or_else(|| std::env::var_os("CLATTERFORGE_LOG_FILE").map(PathBuf::from))
            .or_else(|| {
                is_server_command(&cli.command)
                    .then(|| state.join("logs").join("clatterforge.jsonl"))
            })
    };
    logging::init(LogConfig {
        level,
        file,
        ..Default::default()
    });
    Ok(())
}

fn run() -> Result<()> {
    let raw_args: Vec<String> = std::env::args().collect();
    if let Some(pos) = raw_args
        .iter()
        .position(|a| a == "__local-agent-worker" || a == "--local-worker")
    {
        std::process::exit(crate::agents::run_local_agent_worker(&raw_args[pos + 1..])?);
    }
    let invoked = invoked_command_name();
    let matches = build_command(&invoked).get_matches();
    let cli = Cli::from_arg_matches(&matches)?;

    match &cli.command {
        Commands::LocalAgentWorker { args } => {
            std::process::exit(crate::agents::run_local_agent_worker(args)?)
        }
        Commands::AppcontainerExec { spec, command } => {
            let spec: crate::appcontainer::LaunchSpec =
                serde_json::from_str(spec).context("invalid AppContainer launch spec")?;
            std::process::exit(crate::appcontainer::run(&spec, command)?)
        }
        Commands::FixtureWorker {
            spec,
            token,
            verify,
        } => std::process::exit(crate::fixture::run(spec, token, *verify)?),
        Commands::FixtureDescendant { spec, token } => {
            return crate::fixture::descendant(spec, token);
        }
        Commands::ProviderLauncher { spec, token } => {
            std::process::exit(crate::launcher::run(spec, token)?)
        }
        _ => {}
    }

    let state_resolution = resolve_state(cli.state.as_deref());
    if state_resolution.source == crate::runner::StateSource::FallbackCwd
        && !matches!(cli.command, Commands::Doctor | Commands::Completions(_))
    {
        return Err(ExitError::new(
            crate::cli::transport::ExitCode::Usage,
            "no per-user data directory is available in this environment; pass --state <DIR> or set CLATTERFORGE_STATE",
        )
        .into());
    }
    let state = state_resolution.path;
    configure_logging(&cli, &state)?;

    let config = CliConfig::load(&resolve_config_path(&state))?;
    let printer = Printer::resolve(cli.json, cli.no_color, config.color);
    let ctx = CliContext {
        invoked_name: invoked,
        state,
        state_source: state_resolution.source,
        url: cli.url,
        remote: cli.remote,
        local: cli.local,
        by: cli.by,
        json: cli.json,
        no_color: cli.no_color,
        config,
        printer,
    };

    match &cli.command {
        Commands::LocalAgentWorker { .. }
        | Commands::AppcontainerExec { .. }
        | Commands::FixtureWorker { .. }
        | Commands::FixtureDescendant { .. }
        | Commands::ProviderLauncher { .. } => unreachable!(),
        Commands::Serve {
            bind,
            port,
            ui_assets,
            rotate_token,
            allow_insecure_lan,
        } => {
            ctx.ensure_local("serve")?;
            helpers::run_serve(
                &ctx,
                *bind,
                *port,
                ui_assets.as_ref(),
                *rotate_token,
                *allow_insecure_lan,
            )
        }
        Commands::EdgeGateway {
            port,
            upstream,
            timeout_ms,
        } => {
            ctx.ensure_local("edge-gateway")?;
            helpers::run_edge_gateway(*port, upstream, *timeout_ms)
        }
        Commands::McpServe => {
            ctx.ensure_local("mcp-serve")?;
            helpers::run_mcp_serve(&ctx)
        }

        Commands::Init(args) => {
            ctx.ensure_local("init")?;
            daily::handle_init(&ctx, args)
        }
        Commands::New(args) => daily::handle_new(&ctx, args),
        Commands::Status(args) => daily::handle_status(&ctx, args),
        Commands::Show(args) => daily::handle_show(&ctx, args),
        Commands::Diff(args) => daily::handle_diff(&ctx, args),
        Commands::Logs(args) => {
            if args.task.is_none() {
                ctx.ensure_local("logs")?;
            }
            daily::handle_logs(&ctx, args)
        }
        Commands::Approve(args) => daily::handle_approve(&ctx, args),
        Commands::Run(args) => daily::handle_run(&ctx, args),
        Commands::Review(args) => daily::handle_review(&ctx, args),
        Commands::Retry(args) => daily::handle_retry(&ctx, args),
        Commands::Cancel(args) => daily::handle_cancel(&ctx, args),
        Commands::Reconcile(args) => daily::handle_reconcile(&ctx, args),
        Commands::Apply(args) => daily::handle_apply(&ctx, args),
        Commands::Deliver(args) => daily::handle_deliver(&ctx, args),
        Commands::Stop(args) => daily::handle_stop(&ctx, args),
        Commands::Resume(args) => daily::handle_resume(&ctx, args),
        Commands::Doctor => daily::handle_doctor(&ctx),
        Commands::Completions(args) => completions::run(args, &ctx.invoked_name),

        Commands::Task(args) => groups::handle_task(&ctx, args),
        Commands::Profile(args) => {
            ctx.ensure_local("profile")?;
            groups::handle_profile(&ctx, args)
        }
        Commands::Preset(args) => {
            ctx.ensure_local("preset")?;
            groups::handle_preset(&ctx, args)
        }
        Commands::Agentlet(args) => {
            ctx.ensure_local("agentlet")?;
            groups::handle_agentlet(&ctx, args)
        }
        Commands::Race(args) => {
            ctx.ensure_local("race")?;
            groups::handle_race(&ctx, args)
        }
        Commands::Council(args) => {
            ctx.ensure_local("council")?;
            groups::handle_council(&ctx, args)
        }
        Commands::Lease(args) => groups::handle_lease(&ctx, args),
        Commands::Policy(args) => {
            ctx.ensure_local("policy")?;
            groups::handle_policy(&ctx, args)
        }
        Commands::Grant(args) => {
            ctx.ensure_local("grant")?;
            groups::handle_grant(&ctx, args)
        }
        Commands::Spark(args) => {
            ctx.ensure_local("spark")?;
            groups::handle_spark(&ctx, args)
        }
        Commands::Session(args) => {
            ctx.ensure_local("session")?;
            groups::handle_session(&ctx, args)
        }
        Commands::Inference(args) => {
            ctx.ensure_local("inference")?;
            groups::handle_inference(&ctx, args)
        }
        Commands::Host(args) => {
            ctx.ensure_local("host")?;
            groups::handle_host(&ctx, args)
        }
        Commands::Store(args) => {
            ctx.ensure_local("store")?;
            groups::handle_store(&ctx, args)
        }

        Commands::Legacy(cmd) => legacy::handle(&ctx, cmd),
    }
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
    fn clap_command_tree_has_no_conflicts_for_all_binary_names() {
        on_large_stack(|| {
            for name in ["clatterforge", "clforge", "clatter"] {
                let cmd = build_command(name);
                assert_eq!(cmd.get_name(), name);
                cmd.debug_assert();
            }
        });
    }

    #[test]
    fn legacy_flat_aliases_and_grouped_commands_parse() {
        on_large_stack(|| {
            let cmd = build_command("clforge");
            assert!(
                cmd.clone()
                    .try_get_matches_from(["clforge", "board", "--json"])
                    .is_ok()
            );
            assert!(
                cmd.clone()
                    .try_get_matches_from([
                        "clforge",
                        "board-approve",
                        "abc",
                        "--revision",
                        "1",
                        "--digest",
                        "deadbeef",
                        "--by",
                        "alice",
                    ])
                    .is_ok()
            );
            assert!(
                cmd.clone()
                    .try_get_matches_from(["clforge", "task", "depend", "t1", "--on", "t2"])
                    .is_ok()
            );
            assert!(
                cmd.clone()
                    .try_get_matches_from(["clforge", "store", "show", "t1", "--summary"])
                    .is_ok()
            );
            assert!(
                cmd.clone()
                    .try_get_matches_from(["clforge", "spark", "list", "--json"])
                    .is_ok()
            );
            assert!(
                cmd.clone()
                    .try_get_matches_from(["clforge", "enrollment", "list"])
                    .is_ok()
            );
            assert!(
                cmd.clone()
                    .try_get_matches_from(["clforge", "apply", "prepare", "t1", "--worktree"])
                    .is_ok()
            );
            assert!(
                cmd.clone()
                    .try_get_matches_from([
                        "clforge",
                        "apply",
                        "t1",
                        "--revision",
                        "2",
                        "--digest",
                        "d"
                    ])
                    .is_ok()
            );
            assert!(
                cmd.clone()
                    .try_get_matches_from(["clforge", "stop", "status"])
                    .is_ok()
            );
            assert!(
                cmd.clone()
                    .try_get_matches_from(["clforge", "stop", "--reason", "halt"])
                    .is_ok()
            );

            // `deliver push --remote` must bind to Git remote without setting Cli.remote.
            let default_push = cmd
                .clone()
                .try_get_matches_from(["clforge", "deliver", "push", "t1"])
                .unwrap();
            let parsed_default = Cli::from_arg_matches(&default_push).unwrap();
            assert!(parsed_default.remote.is_none());

            let explicit_push = cmd
                .clone()
                .try_get_matches_from(["clforge", "deliver", "push", "t1", "--remote", "upstream"])
                .unwrap();
            let parsed_push = Cli::from_arg_matches(&explicit_push).unwrap();
            assert!(parsed_push.remote.is_none());
            if let Commands::Deliver(d) = parsed_push.command {
                if let daily::DeliverCmd::Push { remote, .. } = d.command {
                    assert_eq!(remote, "upstream");
                } else {
                    panic!("expected DeliverCmd::Push");
                }
            } else {
                panic!("expected Commands::Deliver");
            }

            let forge_remote = cmd
                .clone()
                .try_get_matches_from(["clforge", "--remote", "lab", "status"])
                .unwrap();
            let parsed_forge = Cli::from_arg_matches(&forge_remote).unwrap();
            assert_eq!(parsed_forge.remote.as_deref(), Some("lab"));

            for council_args in [
                vec![
                    "clforge",
                    "council",
                    "create",
                    "--workflow",
                    "wf-1",
                    "--seat",
                    "s1=auditor",
                    "--seat",
                    "s2=falsifier",
                    "--rounds",
                    "2",
                ],
                vec![
                    "clforge", "council", "create", "--task", "t-1", "--seat", "s1", "--seat", "s2",
                ],
                vec!["clforge", "council", "show", "c-1"],
                vec!["clforge", "council", "approve", "c-1", "--digest", "abc"],
                vec!["clforge", "council", "run", "c-1"],
                vec!["clforge", "council", "promote", "c-1"],
                vec!["clforge", "council", "reconcile", "c-1"],
                vec!["clforge", "council", "close", "c-1"],
                vec!["clforge", "council", "retry-seat", "c-1", "--seat", "s1"],
                vec!["clforge", "council", "continue", "c-1", "--quorum"],
            ] {
                assert!(
                    cmd.clone().try_get_matches_from(&council_args).is_ok(),
                    "failed parsing {council_args:?}"
                );
            }
            assert!(
                cmd.clone()
                    .try_get_matches_from([
                        "clforge", "council", "create", "--seat", "s1", "--seat", "s2"
                    ])
                    .is_err(),
                "council create without --workflow or --task must fail"
            );
            assert!(
                cmd.clone()
                    .try_get_matches_from([
                        "clforge",
                        "council",
                        "create",
                        "--workflow",
                        "w",
                        "--task",
                        "t",
                        "--seat",
                        "s1",
                        "--seat",
                        "s2"
                    ])
                    .is_err(),
                "council create with both --workflow and --task must fail"
            );
        });
    }
}
