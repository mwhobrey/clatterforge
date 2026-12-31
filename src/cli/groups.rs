//! Grouped management subcommands (`task`, `profile`, `preset`, `agentlet`, `race`, `council`,
//! `lease`, `policy`, `grant`, `spark`, `session`, `inference`, `host`, and hidden `store`).

use crate::cli::helpers::{self, CliContext, OrchestrateAction, StoreAction};
use crate::service::ClearScope;
use crate::store::FakeOutcome;
use anyhow::Result;
use clap::{ArgGroup, Args, Subcommand};
use std::path::PathBuf;

// --- task ---

#[derive(Args, Debug)]
pub struct TaskArgs {
    #[command(subcommand)]
    pub command: TaskCmd,
}

#[derive(Subcommand, Debug)]
pub enum TaskCmd {
    /// Record that `task` cannot run until `--on` reaches `accepted`.
    Depend {
        task: String,
        #[arg(long = "on")]
        on: String,
    },
    /// Delete a single non-live task or workflow.
    Delete { task: String },
    /// Clear finished/failed tasks and workflows from the board.
    Clear {
        #[arg(long, value_enum, default_value = "failed")]
        scope: ClearScope,
    },
    /// Manage bounded workflow planning briefs.
    Plan(PlanArgs),
    /// Change a task's verifier sandbox level within its preset's ceiling.
    SandboxRequest {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        level: String,
        #[arg(long, default_value = "")]
        reason: String,
    },
}

#[derive(Args, Debug)]
pub struct PlanArgs {
    #[command(subcommand)]
    pub command: PlanCmd,
}

#[derive(Subcommand, Debug)]
pub enum PlanCmd {
    /// Print a bounded planning brief for a workflow.
    Export {
        task: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Import an operator-written plan into a workflow awaiting approval.
    Import {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        file: PathBuf,
        #[arg(long, default_value = "desktop_chat")]
        source: String,
    },
    /// Run a read-only decomposer preset to split the objective into a validated TaskGraph DAG.
    Decompose {
        task: String,
        #[arg(long)]
        revision: Option<u64>,
        #[arg(long)]
        preset: String,
        #[arg(long, default_value_t = crate::task_graph::DEFAULT_DECOMPOSE_ATTEMPTS)]
        max_attempts: usize,
    },
}

pub fn handle_task(ctx: &CliContext, args: &TaskArgs) -> Result<()> {
    match &args.command {
        TaskCmd::Depend { task, on } => helpers::run_board_depend(ctx, task, on),
        TaskCmd::Delete { task } => helpers::run_board_delete(ctx, task),
        TaskCmd::Clear { scope } => helpers::run_board_clear(ctx, *scope),
        TaskCmd::Plan(plan) => {
            ctx.ensure_local("task plan")?;
            match &plan.command {
                PlanCmd::Export { task, out } => {
                    helpers::run_workflow_plan_export(ctx, task, out.as_ref())
                }
                PlanCmd::Import {
                    task,
                    revision,
                    file,
                    source,
                } => helpers::run_workflow_plan_import(ctx, task, *revision, file, source),
                PlanCmd::Decompose {
                    task,
                    revision,
                    preset,
                    max_attempts,
                } => helpers::run_workflow_plan_decompose(
                    ctx,
                    task,
                    *revision,
                    preset,
                    *max_attempts,
                ),
            }
        }
        TaskCmd::SandboxRequest {
            task,
            revision,
            level,
            reason,
        } => {
            ctx.ensure_local("task sandbox-request")?;
            helpers::run_sandbox_request(ctx, task, *revision, level, reason)
        }
    }
}

// --- profile ---

#[derive(Args, Debug)]
pub struct ProfileArgs {
    #[command(subcommand)]
    pub command: ProfileCmd,
}

#[derive(Subcommand, Debug)]
pub enum ProfileCmd {
    List,
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        config: PathBuf,
        #[arg(long = "worker", required = true)]
        workers: Vec<String>,
        #[arg(long, default_value_t = 4)]
        max_steps: usize,
        #[arg(long, default_value_t = 120000)]
        decision_timeout_ms: u64,
    },
    Update {
        #[arg(long)]
        name: String,
        #[arg(long)]
        config: PathBuf,
        #[arg(long = "worker", required = true)]
        workers: Vec<String>,
        #[arg(long, default_value_t = 4)]
        max_steps: usize,
        #[arg(long, default_value_t = 120000)]
        decision_timeout_ms: u64,
    },
    Timeouts {
        #[arg(long)]
        name: String,
        #[arg(long)]
        generation_timeout_ms: Option<u64>,
        #[arg(long)]
        generation_idle_timeout_ms: Option<u64>,
        #[arg(long)]
        verification_timeout_ms: Option<u64>,
        #[arg(long)]
        require_clean: Option<bool>,
    },
    Delete {
        name: String,
    },
    ReOnboard {
        #[arg(long)]
        name: String,
        #[arg(long)]
        low_spec: Option<bool>,
        #[arg(long)]
        refresh_scope: bool,
        #[arg(long)]
        refresh_verifier: bool,
    },
}

pub fn handle_profile(ctx: &CliContext, args: &ProfileArgs) -> Result<()> {
    match &args.command {
        ProfileCmd::List => helpers::run_profile_list(ctx),
        ProfileCmd::Create {
            name,
            config,
            workers,
            max_steps,
            decision_timeout_ms,
        } => helpers::run_profile_create_or_update(
            ctx,
            false,
            name,
            config,
            workers,
            *max_steps,
            *decision_timeout_ms,
        ),
        ProfileCmd::Update {
            name,
            config,
            workers,
            max_steps,
            decision_timeout_ms,
        } => helpers::run_profile_create_or_update(
            ctx,
            true,
            name,
            config,
            workers,
            *max_steps,
            *decision_timeout_ms,
        ),
        ProfileCmd::Timeouts {
            name,
            generation_timeout_ms,
            generation_idle_timeout_ms,
            verification_timeout_ms,
            require_clean,
        } => helpers::run_profile_timeouts(
            ctx,
            name,
            *generation_timeout_ms,
            *generation_idle_timeout_ms,
            *verification_timeout_ms,
            *require_clean,
        ),
        ProfileCmd::Delete { name } => helpers::run_profile_delete(ctx, name),
        ProfileCmd::ReOnboard {
            name,
            low_spec,
            refresh_scope,
            refresh_verifier,
        } => {
            helpers::run_profile_reonboard(ctx, name, *low_spec, *refresh_scope, *refresh_verifier)
        }
    }
}

// --- preset ---

#[derive(Args, Debug)]
pub struct PresetArgs {
    #[command(subcommand)]
    pub command: PresetCmd,
}

#[derive(Args, Debug)]
pub struct PresetCreateArgs {
    #[arg(long)]
    pub name: String,
    #[arg(long)]
    pub repository: PathBuf,
    #[arg(long)]
    pub model: String,
    #[arg(long)]
    pub cursor_node: Option<PathBuf>,
    #[arg(long)]
    pub cursor_index_js: Option<PathBuf>,
    #[arg(long)]
    pub codex_executable: Option<PathBuf>,
    #[arg(long)]
    pub codex_home: Option<PathBuf>,
    #[arg(long)]
    pub agy_executable: Option<PathBuf>,
    #[arg(long)]
    pub grok_executable: Option<PathBuf>,
    #[arg(long)]
    pub local_executable: Option<PathBuf>,
    #[arg(long)]
    pub local_endpoint: Option<String>,
    #[arg(long, value_delimiter = ',')]
    pub allowed_files: Vec<String>,
    #[arg(long, value_delimiter = ',')]
    pub verification_files: Vec<String>,
    #[arg(long)]
    pub verify_executable: PathBuf,
    #[arg(long, value_delimiter = ',')]
    pub verify_args: Vec<String>,
    #[arg(long, default_value_t = 120_000)]
    pub generation_timeout_ms: u64,
    #[arg(long)]
    pub generation_idle_timeout_ms: Option<u64>,
    #[arg(long, default_value_t = 30_000)]
    pub verification_timeout_ms: u64,
}

#[derive(Subcommand, Debug)]
pub enum PresetCmd {
    List,
    Show {
        name: String,
    },
    Create(Box<PresetCreateArgs>),
    Delete {
        name: String,
    },
    Routing {
        name: String,
        #[arg(long)]
        tier: Option<String>,
        #[arg(long, value_delimiter = ',')]
        allowed_models: Vec<String>,
        #[arg(long)]
        context_limit: Option<u32>,
        #[arg(long)]
        output_limit: Option<u32>,
    },
    Sandbox {
        name: String,
        #[arg(long)]
        clear: bool,
        #[arg(long, default_value = "docker")]
        backend: String,
        #[arg(long)]
        docker: Option<PathBuf>,
        #[arg(long)]
        image: Option<String>,
        #[arg(long = "arg", allow_hyphen_values = true)]
        command: Vec<String>,
        #[arg(long, default_value = "1000:1000")]
        user: String,
        #[arg(long, default_value = "isolated")]
        default_level: String,
        #[arg(long, default_value = "isolated")]
        ceiling: String,
        #[arg(long = "env")]
        env_passthrough: Vec<String>,
        #[arg(long = "read-only")]
        read_only_paths: Vec<PathBuf>,
        #[arg(long, default_value_t = 2048)]
        memory_mb: u32,
        #[arg(long, default_value_t = 2)]
        cpus: u32,
        #[arg(long, default_value_t = 512)]
        pids: u32,
    },
    Env {
        name: String,
        #[arg(long = "pass")]
        passthrough: Vec<String>,
    },
}

pub fn handle_preset(ctx: &CliContext, args: &PresetArgs) -> Result<()> {
    match &args.command {
        PresetCmd::List => helpers::run_preset_list(ctx),
        PresetCmd::Show { name } => helpers::run_preset_show(ctx, name),
        PresetCmd::Create(create) => helpers::run_preset_create(
            ctx,
            &create.name,
            &create.repository,
            &create.model,
            create.cursor_node.as_ref(),
            create.cursor_index_js.as_ref(),
            create.codex_executable.as_ref(),
            create.codex_home.as_ref(),
            create.agy_executable.as_ref(),
            create.grok_executable.as_ref(),
            create.local_executable.as_ref(),
            create.local_endpoint.as_deref(),
            &create.allowed_files,
            &create.verification_files,
            &create.verify_executable,
            &create.verify_args,
            create.generation_timeout_ms,
            create.generation_idle_timeout_ms,
            create.verification_timeout_ms,
        ),
        PresetCmd::Delete { name } => helpers::run_preset_delete(ctx, name),
        PresetCmd::Routing {
            name,
            tier,
            allowed_models,
            context_limit,
            output_limit,
        } => helpers::run_preset_routing_with_window(
            ctx,
            name,
            tier.as_deref(),
            allowed_models,
            *context_limit,
            *output_limit,
        ),
        PresetCmd::Sandbox {
            name,
            clear,
            backend,
            docker,
            image,
            command,
            user,
            default_level,
            ceiling,
            env_passthrough,
            read_only_paths,
            memory_mb,
            cpus,
            pids,
        } => helpers::run_preset_sandbox(
            ctx,
            name,
            *clear,
            backend,
            docker.as_ref(),
            image.as_deref(),
            command,
            user,
            default_level,
            ceiling,
            env_passthrough,
            read_only_paths,
            *memory_mb,
            *cpus,
            *pids,
        ),
        PresetCmd::Env { name, passthrough } => helpers::run_preset_env(ctx, name, passthrough),
    }
}

// --- agentlet ---

#[derive(Args, Debug)]
pub struct AgentletArgs {
    #[command(subcommand)]
    pub command: AgentletCmd,
}

#[derive(Subcommand, Debug)]
pub enum AgentletCmd {
    List,
    Show {
        id: String,
        #[arg(long)]
        version: u32,
    },
    Import {
        #[arg(long)]
        definition: PathBuf,
    },
    Bind {
        id: String,
        #[arg(long)]
        version: u32,
        #[arg(long)]
        preset: String,
        #[arg(long)]
        name: String,
    },
}

pub fn handle_agentlet(ctx: &CliContext, args: &AgentletArgs) -> Result<()> {
    match &args.command {
        AgentletCmd::List => helpers::run_agentlet_list(ctx),
        AgentletCmd::Show { id, version } => helpers::run_agentlet_show(ctx, id, *version),
        AgentletCmd::Import { definition } => helpers::run_agentlet_import(ctx, definition),
        AgentletCmd::Bind {
            id,
            version,
            preset,
            name,
        } => helpers::run_agentlet_bind(ctx, id, *version, preset, name),
    }
}

// --- race ---

#[derive(Args, Debug)]
pub struct RaceArgs {
    #[command(subcommand)]
    pub command: RaceCmd,
}

#[derive(Subcommand, Debug)]
pub enum RaceCmd {
    Create {
        #[arg(long = "preset", required = true)]
        presets: Vec<String>,
        #[arg(long)]
        objective: String,
        #[arg(long)]
        acceptance: String,
    },
    Show {
        race: String,
    },
    Approve {
        race: String,
        #[arg(long)]
        digest: String,
    },
    Run {
        race: String,
    },
    Pick {
        race: String,
        #[arg(long)]
        task: String,
        #[arg(long)]
        digest: String,
    },
}

pub fn handle_race(ctx: &CliContext, args: &RaceArgs) -> Result<()> {
    match &args.command {
        RaceCmd::Create {
            presets,
            objective,
            acceptance,
        } => helpers::run_race_create(ctx, presets, objective, acceptance),
        RaceCmd::Show { race } => helpers::run_race_show(ctx, race),
        RaceCmd::Approve { race, digest } => helpers::run_race_approve(ctx, race, digest),
        RaceCmd::Run { race } => helpers::run_race_run(ctx, race),
        RaceCmd::Pick { race, task, digest } => helpers::run_race_pick(ctx, race, task, digest),
    }
}

// --- council ---

#[derive(Args, Debug)]
pub struct CouncilArgs {
    #[command(subcommand)]
    pub command: CouncilCmd,
}

#[derive(Subcommand, Debug)]
pub enum CouncilCmd {
    /// Create a Mode A (planning) or Mode B (review) read-only adversarial council.
    #[command(group = ArgGroup::new("target").required(true).args(["workflow", "task"]))]
    Create {
        #[arg(long)]
        workflow: Option<String>,
        #[arg(long)]
        task: Option<String>,
        #[arg(long = "seat", required = true)]
        seats: Vec<String>,
        #[arg(long, default_value_t = 2)]
        rounds: u8,
    },
    /// Show council state, metrics, and dossier preview.
    Show { council: String },
    /// Approve a council bound to its exact approval digest.
    Approve {
        council: String,
        #[arg(long)]
        digest: String,
    },
    /// Execute an approved council (Round 1 and optional Round 2).
    Run { council: String },
    /// Promote a completed Mode A planning council dossier into the workflow's operator_plan.
    Promote { council: String },
    /// Reconcile an interrupted running council (whose process/lease is confirmed cleared) as unknown.
    Reconcile { council: String },
    /// Close a finished, failed, unknown, or abandoned council.
    Close { council: String },
    /// Explicitly retry a single failed seat in a partial round.
    RetrySeat {
        council: String,
        #[arg(long)]
        seat: String,
    },
    /// Explicitly continue a partial council with its reduced succeeded quorum.
    Continue {
        council: String,
        #[arg(long, default_value_t = false)]
        quorum: bool,
    },
}

pub fn handle_council(ctx: &CliContext, args: &CouncilArgs) -> Result<()> {
    match &args.command {
        CouncilCmd::Create {
            workflow,
            task,
            seats,
            rounds,
        } => helpers::run_council_create(ctx, workflow.as_deref(), task.as_deref(), seats, *rounds),
        CouncilCmd::Show { council } => helpers::run_council_show(ctx, council),
        CouncilCmd::Approve { council, digest } => {
            helpers::run_council_approve(ctx, council, digest)
        }
        CouncilCmd::Run { council } => helpers::run_council_run(ctx, council),
        CouncilCmd::Promote { council } => helpers::run_council_promote(ctx, council),
        CouncilCmd::Reconcile { council } => helpers::run_council_reconcile(ctx, council),
        CouncilCmd::Close { council } => helpers::run_council_close(ctx, council),
        CouncilCmd::RetrySeat { council, seat } => {
            helpers::run_council_retry_seat(ctx, council, seat)
        }
        CouncilCmd::Continue { council, quorum } => {
            helpers::run_council_continue(ctx, council, *quorum)
        }
    }
}

// --- lease ---

#[derive(Args, Debug)]
pub struct LeaseArgs {
    #[command(subcommand)]
    pub command: LeaseCmd,
}

#[derive(Subcommand, Debug)]
pub enum LeaseCmd {
    List,
    Acknowledge {
        #[arg(long)]
        resource: String,
        #[arg(long)]
        reason: String,
    },
}

pub fn handle_lease(ctx: &CliContext, args: &LeaseArgs) -> Result<()> {
    match &args.command {
        LeaseCmd::List => helpers::run_board_leases(ctx),
        LeaseCmd::Acknowledge { resource, reason } => {
            helpers::run_board_leases_ack(ctx, resource, reason)
        }
    }
}

// --- policy ---

#[derive(Args, Debug)]
pub struct PolicyArgs {
    #[command(subcommand)]
    pub command: PolicyCmd,
}

#[derive(Subcommand, Debug)]
pub enum PolicyCmd {
    Create {
        #[arg(long)]
        repository: String,
        #[arg(long)]
        max_tasks: usize,
        #[arg(long)]
        expires_in_ms: u64,
        #[arg(long)]
        experiments: Option<PathBuf>,
        #[arg(long)]
        real_tasks: Option<PathBuf>,
    },
    Show {
        policy: String,
    },
    Revoke {
        policy: String,
        #[arg(long)]
        reason: String,
    },
    HoldMyBeer {
        #[arg(long)]
        policy: String,
        #[arg(long, default_value_t = 16384)]
        budget: usize,
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
        #[arg(long, default_value_t = 5000)]
        verification_timeout_ms: u64,
        #[arg(long, default_value_t = 32768)]
        log_bytes: usize,
    },
}

pub fn handle_policy(ctx: &CliContext, args: &PolicyArgs) -> Result<()> {
    match &args.command {
        PolicyCmd::Create {
            repository,
            max_tasks,
            expires_in_ms,
            experiments,
            real_tasks,
        } => helpers::run_policy_create(
            ctx,
            repository,
            *max_tasks,
            *expires_in_ms,
            experiments.as_ref(),
            real_tasks.as_ref(),
        ),
        PolicyCmd::Show { policy } => helpers::run_policy_show(ctx, policy),
        PolicyCmd::Revoke { policy, reason } => helpers::run_policy_revoke(ctx, policy, reason),
        PolicyCmd::HoldMyBeer {
            policy,
            budget,
            timeout_ms,
            verification_timeout_ms,
            log_bytes,
        } => helpers::run_hold_my_beer(
            ctx,
            policy,
            *budget,
            *timeout_ms,
            *verification_timeout_ms,
            *log_bytes,
        ),
    }
}

// --- grant ---

#[derive(Args, Debug)]
pub struct GrantArgs {
    #[command(subcommand)]
    pub command: GrantCmd,
}

#[derive(Subcommand, Debug)]
pub enum GrantCmd {
    List,
    Show {
        grant: String,
    },
    Create {
        #[arg(long)]
        principal: String,
        #[arg(long)]
        repository: PathBuf,
        #[arg(long, value_delimiter = ',')]
        backends: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        operations: Vec<String>,
        #[arg(long)]
        hold_my_beer: bool,
        #[arg(long)]
        max_tasks: usize,
        #[arg(long)]
        expires_in_ms: u64,
    },
    Revoke {
        grant: String,
        #[arg(long)]
        reason: String,
    },
}

pub fn handle_grant(ctx: &CliContext, args: &GrantArgs) -> Result<()> {
    match &args.command {
        GrantCmd::List => helpers::run_grant_list(ctx),
        GrantCmd::Show { grant } => helpers::run_grant_show(ctx, grant),
        GrantCmd::Create {
            principal,
            repository,
            backends,
            operations,
            hold_my_beer,
            max_tasks,
            expires_in_ms,
        } => helpers::run_grant_create(
            ctx,
            principal,
            repository,
            backends,
            operations,
            *hold_my_beer,
            *max_tasks,
            *expires_in_ms,
        ),
        GrantCmd::Revoke { grant, reason } => helpers::run_grant_revoke(ctx, grant, reason),
    }
}

// --- spark ---

#[derive(Args, Debug)]
pub struct SparkArgs {
    #[command(subcommand)]
    pub command: SparkCmd,
}

#[derive(Subcommand, Debug)]
pub enum SparkCmd {
    List,
    Show {
        client: String,
    },
    Create {
        #[arg(long)]
        display_name: String,
        #[arg(long, default_value = "generic-mcp-client")]
        client_type: String,
        #[arg(long, value_delimiter = ',')]
        operations: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        repositories: Vec<PathBuf>,
        #[arg(long)]
        token_file: Option<PathBuf>,
    },
    Revoke {
        client: String,
        #[arg(long)]
        reason: String,
    },
    /// Replace the operations an existing Spark may use, effective on its next call.
    SetOperations {
        client: String,
        /// The complete new list: inspect, submit, approve, reject, resume, cancel, attach.
        #[arg(long, value_delimiter = ',', required = true)]
        operations: Vec<String>,
    },
    RotateCredential {
        client: String,
        #[arg(long)]
        token_file: Option<PathBuf>,
    },
    EffectivePermissions {
        client: String,
    },
}

pub fn handle_spark(ctx: &CliContext, args: &SparkArgs) -> Result<()> {
    match &args.command {
        SparkCmd::List => helpers::run_spark_list(ctx),
        SparkCmd::Show { client } => helpers::run_spark_show(ctx, client),
        SparkCmd::Create {
            display_name,
            client_type,
            operations,
            repositories,
            token_file,
        } => helpers::run_spark_create(
            ctx,
            display_name,
            client_type,
            operations,
            repositories,
            token_file.as_ref(),
        ),
        SparkCmd::Revoke { client, reason } => helpers::run_spark_revoke(ctx, client, reason),
        SparkCmd::SetOperations { client, operations } => {
            helpers::run_spark_set_operations(ctx, client, operations)
        }
        SparkCmd::RotateCredential { client, token_file } => {
            helpers::run_spark_rotate(ctx, client, token_file.as_ref())
        }
        SparkCmd::EffectivePermissions { client } => helpers::run_spark_permissions(ctx, client),
    }
}

// --- session ---

#[derive(Args, Debug)]
pub struct SessionArgs {
    #[command(subcommand)]
    pub command: SessionCmd,
}

#[derive(Subcommand, Debug)]
pub enum SessionCmd {
    List,
    Revoke { id: String },
    RevokeAll,
}

pub fn handle_session(ctx: &CliContext, args: &SessionArgs) -> Result<()> {
    match &args.command {
        SessionCmd::List => helpers::run_sessions_list(ctx),
        SessionCmd::Revoke { id } => helpers::run_sessions_revoke(ctx, id),
        SessionCmd::RevokeAll => helpers::run_sessions_revoke_all(ctx),
    }
}

// --- inference ---

#[derive(Args, Debug)]
pub struct InferenceArgs {
    #[command(subcommand)]
    pub command: InferenceCmd,
}

#[derive(Subcommand, Debug)]
pub enum InferenceCmd {
    Capabilities,
    Create {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        request: PathBuf,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        registry: Option<PathBuf>,
    },
    Run {
        job: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        one_turn: bool,
    },
    Show {
        job: String,
        #[arg(long)]
        summary: bool,
    },
    Events {
        job: String,
    },
    Cancel {
        job: String,
        #[arg(long)]
        revision: u64,
    },
    Reconcile {
        job: String,
        #[arg(long)]
        revision: u64,
    },
    RegistryImport {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        registry: PathBuf,
    },
    Resources {
        #[arg(long)]
        config: PathBuf,
    },
    ReleaseResource {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        resource: String,
        #[arg(long)]
        reason: String,
    },
}

pub fn handle_inference(ctx: &CliContext, args: &InferenceArgs) -> Result<()> {
    match &args.command {
        InferenceCmd::Capabilities => helpers::run_capabilities(),
        InferenceCmd::Create {
            config,
            request,
            target,
            registry,
        } => helpers::run_inference_create(
            ctx,
            config,
            request,
            target.as_deref(),
            registry.as_ref(),
        ),
        InferenceCmd::Run {
            job,
            revision,
            target,
            one_turn,
        } => helpers::run_inference_run(ctx, job, *revision, target.as_deref(), *one_turn),
        InferenceCmd::Show { job, summary } => helpers::run_inference_show(ctx, job, *summary),
        InferenceCmd::Events { job } => helpers::run_inference_events(ctx, job),
        InferenceCmd::Cancel { job, revision } => {
            helpers::run_inference_cancel(ctx, job, *revision)
        }
        InferenceCmd::Reconcile { job, revision } => {
            helpers::run_inference_reconcile(ctx, job, *revision)
        }
        InferenceCmd::RegistryImport { config, registry } => {
            helpers::run_inference_registry_import(ctx, config, registry)
        }
        InferenceCmd::Resources { config } => helpers::run_inference_resources(config),
        InferenceCmd::ReleaseResource {
            config,
            resource,
            reason,
        } => helpers::run_inference_release_resource(ctx, config, resource, reason),
    }
}

// --- host ---

#[derive(Args, Debug)]
pub struct HostArgs {
    #[command(subcommand)]
    pub command: HostCmd,
}

#[derive(Subcommand, Debug)]
pub enum HostCmd {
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
    UiServe {
        #[arg(long)]
        assets: PathBuf,
        #[arg(long, default_value = "127.0.0.1")]
        bind: std::net::IpAddr,
        #[arg(long, default_value_t = 8080)]
        port: u16,
        #[arg(long, default_value_t = false)]
        allow_insecure_lan: bool,
    },
    EdgeGateway {
        #[arg(long, default_value_t = 8789)]
        port: u16,
        #[arg(long)]
        upstream: String,
        #[arg(long, default_value_t = 15_000)]
        timeout_ms: u64,
    },
    McpServe,
    Analytics,
}

pub fn handle_host(ctx: &CliContext, args: &HostArgs) -> Result<()> {
    match &args.command {
        HostCmd::Serve {
            bind,
            port,
            ui_assets,
            rotate_token,
            allow_insecure_lan,
        } => helpers::run_serve(
            ctx,
            *bind,
            *port,
            ui_assets.as_ref(),
            *rotate_token,
            *allow_insecure_lan,
        ),
        HostCmd::UiServe {
            assets,
            bind,
            port,
            allow_insecure_lan,
        } => helpers::run_ui_serve(ctx, assets, *bind, *port, *allow_insecure_lan),
        HostCmd::EdgeGateway {
            port,
            upstream,
            timeout_ms,
        } => helpers::run_edge_gateway(*port, upstream, *timeout_ms),
        HostCmd::McpServe => helpers::run_mcp_serve(ctx),
        HostCmd::Analytics => helpers::run_analytics(ctx),
    }
}

// --- store (hidden v0.1 single-engine JSON plumbing) ---

#[derive(Args, Debug)]
pub struct StoreArgs {
    #[command(subcommand)]
    pub command: StoreCmd,
}

#[derive(Subcommand, Debug)]
pub enum StoreCmd {
    Register {
        path: PathBuf,
    },
    Context {
        repository: String,
        objective: String,
        #[arg(long, default_value_t = 16384)]
        budget: usize,
    },
    Create {
        repository: String,
        objective: String,
        #[arg(long)]
        acceptance: String,
        #[arg(long)]
        contents: String,
        #[arg(long, default_value_t = 16384)]
        budget: usize,
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
        #[arg(long, default_value_t = 5000)]
        verification_timeout_ms: u64,
        #[arg(long, default_value_t = 32768)]
        log_bytes: usize,
    },
    List,
    CreateCodex {
        repository: String,
        objective: String,
        #[arg(long)]
        acceptance: String,
        #[arg(long)]
        contents: String,
        #[arg(long)]
        output_file: String,
        #[arg(long)]
        codex_executable: PathBuf,
        #[arg(long)]
        codex_home: PathBuf,
        #[arg(long)]
        model: String,
        #[arg(long)]
        verify_executable: PathBuf,
        #[arg(long, allow_hyphen_values = true)]
        verify_arg: Vec<String>,
        #[arg(long, default_value_t = 16384)]
        budget: usize,
        #[arg(long, default_value_t = 120000)]
        timeout_ms: u64,
        #[arg(long, default_value_t = 30000)]
        verification_timeout_ms: u64,
        #[arg(long, default_value_t = 32768)]
        log_bytes: usize,
    },
    Show {
        task: String,
        #[arg(long)]
        summary: bool,
    },
    Events {
        task: String,
    },
    Revise {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        contents: String,
        #[arg(long, value_enum, default_value = "success")]
        outcome: FakeOutcome,
    },
    Approve {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        digest: String,
    },
    Run {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    Reconcile {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    Cancel {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    Review {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        digest: String,
        #[arg(long)]
        accept: bool,
    },
    // Allow accessing orchestrate/review helpers if needed in tests.
    #[command(hide = true)]
    OrchestrateReview {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        digest: String,
        #[arg(long)]
        accept: bool,
    },
}

pub fn handle_store(ctx: &CliContext, args: &StoreArgs) -> Result<()> {
    match &args.command {
        StoreCmd::Register { path } => helpers::run_store(ctx, StoreAction::Register { path }),
        StoreCmd::Context {
            repository,
            objective,
            budget,
        } => helpers::run_store(
            ctx,
            StoreAction::Context {
                repository,
                objective,
                budget: *budget,
            },
        ),
        StoreCmd::Create {
            repository,
            objective,
            acceptance,
            contents,
            budget,
            timeout_ms,
            verification_timeout_ms,
            log_bytes,
        } => helpers::run_store(
            ctx,
            StoreAction::Create {
                repository,
                objective,
                acceptance,
                contents,
                budget: *budget,
                timeout_ms: *timeout_ms,
                verification_timeout_ms: *verification_timeout_ms,
                log_bytes: *log_bytes,
            },
        ),
        StoreCmd::List => helpers::run_store(ctx, StoreAction::List),
        StoreCmd::CreateCodex {
            repository,
            objective,
            acceptance,
            contents,
            output_file,
            codex_executable,
            codex_home,
            model,
            verify_executable,
            verify_arg,
            budget,
            timeout_ms,
            verification_timeout_ms,
            log_bytes,
        } => helpers::run_store(
            ctx,
            StoreAction::CreateCodex {
                repository,
                objective,
                acceptance,
                contents,
                output_file,
                codex_executable,
                codex_home,
                model,
                verify_executable,
                verify_arg,
                budget: *budget,
                timeout_ms: *timeout_ms,
                verification_timeout_ms: *verification_timeout_ms,
                log_bytes: *log_bytes,
            },
        ),
        StoreCmd::Show { task, summary } => helpers::run_store(
            ctx,
            StoreAction::Show {
                task,
                summary: *summary,
            },
        ),
        StoreCmd::Events { task } => helpers::run_store(ctx, StoreAction::Events { task }),
        StoreCmd::Revise {
            task,
            revision,
            contents,
            outcome,
        } => helpers::run_store(
            ctx,
            StoreAction::Revise {
                task,
                revision: *revision,
                contents,
                outcome: outcome.clone(),
            },
        ),
        StoreCmd::Approve {
            task,
            revision,
            digest,
        } => helpers::run_store(
            ctx,
            StoreAction::Approve {
                task,
                revision: *revision,
                digest,
            },
        ),
        StoreCmd::Run { task, revision } => helpers::run_store(
            ctx,
            StoreAction::Run {
                task,
                revision: *revision,
            },
        ),
        StoreCmd::Reconcile { task, revision } => helpers::run_store(
            ctx,
            StoreAction::Reconcile {
                task,
                revision: *revision,
            },
        ),
        StoreCmd::Cancel { task, revision } => helpers::run_store(
            ctx,
            StoreAction::Cancel {
                task,
                revision: *revision,
            },
        ),
        StoreCmd::Review {
            task,
            revision,
            digest,
            accept,
        } => helpers::run_store(
            ctx,
            StoreAction::Review {
                task,
                revision: *revision,
                digest,
                accept: *accept,
            },
        ),
        StoreCmd::OrchestrateReview {
            task,
            revision,
            digest,
            accept,
        } => helpers::run_orchestrate(
            ctx,
            OrchestrateAction::Review {
                task,
                revision: *revision,
                digest,
                accept: *accept,
            },
        ),
    }
}
