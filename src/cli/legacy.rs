//! Hidden legacy flat subcommands preserved for backwards compatibility (ADR 0019).

use crate::cli::helpers::{self, CliContext, OrchestrateAction, StoreAction, parse_review_comment};
use crate::service::ClearScope;
use crate::store::{FakeOutcome, ReviewComment};
use anyhow::Result;
use clap::Subcommand;
use std::path::PathBuf;

#[derive(Subcommand, Debug)]
pub enum LegacyCommands {
    #[command(hide = true)]
    AgentletImport {
        #[arg(long)]
        definition: PathBuf,
    },
    #[command(hide = true)]
    AgentletList,
    #[command(hide = true)]
    AgentletShow {
        id: String,
        #[arg(long)]
        version: u32,
    },
    #[command(hide = true)]
    AgentletBind {
        id: String,
        #[arg(long)]
        version: u32,
        #[arg(long)]
        preset: String,
        #[arg(long)]
        name: String,
    },
    #[command(hide = true)]
    WorkflowProfileCreate {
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
    #[command(hide = true)]
    WorkflowProfileList,
    #[command(hide = true)]
    WorkflowProfileUpdate {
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
    #[command(hide = true)]
    WorkflowProfileTimeouts {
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
    #[command(hide = true)]
    WorkflowProfileDelete { name: String },
    #[command(hide = true)]
    WorkflowCreate {
        #[arg(long)]
        profile: String,
        #[arg(long)]
        objective: String,
        #[arg(long)]
        acceptance: String,
        #[arg(long = "allowed-file")]
        allowed_files: Vec<String>,
        #[arg(long)]
        auto_scope: bool,
        #[arg(long)]
        generation_timeout_ms: Option<u64>,
        #[arg(long)]
        generation_idle_timeout_ms: Option<u64>,
        #[arg(long)]
        verification_timeout_ms: Option<u64>,
        #[arg(long)]
        require_clean: Option<bool>,
    },
    #[command(hide = true)]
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
    #[command(hide = true)]
    WorkflowShow { task: String },
    #[command(name = "agent-preset-sandbox", hide = true)]
    AgentPresetSandbox {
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
    #[command(name = "agent-preset-env", hide = true)]
    AgentPresetEnv {
        name: String,
        #[arg(long = "pass")]
        passthrough: Vec<String>,
    },
    #[command(name = "sandbox-request", hide = true)]
    SandboxRequest {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        level: String,
        #[arg(long, default_value = "")]
        reason: String,
    },
    #[command(name = "race-create", hide = true)]
    RaceCreate {
        #[arg(long = "preset", required = true)]
        presets: Vec<String>,
        #[arg(long)]
        objective: String,
        #[arg(long)]
        acceptance: String,
    },
    #[command(name = "race-approve", hide = true)]
    RaceApprove {
        race: String,
        #[arg(long)]
        digest: String,
    },
    #[command(name = "race-run", hide = true)]
    RaceRun { race: String },
    #[command(name = "race-show", hide = true)]
    RaceShow { race: String },
    #[command(name = "race-pick", hide = true)]
    RacePick {
        race: String,
        #[arg(long)]
        task: String,
        #[arg(long)]
        digest: String,
    },
    #[command(name = "deliver-commit", hide = true)]
    DeliverCommit {
        task: String,
        #[arg(long)]
        digest: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        message_file: Option<PathBuf>,
    },
    #[command(name = "deliver-push", hide = true)]
    DeliverPush {
        task: String,
        #[arg(long = "remote", id = "legacy_git_remote", default_value = "origin")]
        remote: String,
    },
    #[command(name = "deliver-pr", hide = true)]
    DeliverPr {
        task: String,
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        ready: bool,
        #[arg(long, default_value = "gh")]
        gh: PathBuf,
    },
    #[command(name = "deliver-show", hide = true)]
    DeliverShow { task: String },
    #[command(name = "workflow-plan-export", hide = true)]
    WorkflowPlanExport {
        task: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    #[command(name = "workflow-plan-import", hide = true)]
    WorkflowPlanImport {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        file: PathBuf,
        #[arg(long, default_value = "desktop_chat")]
        source: String,
    },
    #[command(hide = true)]
    Onboard {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        endpoint: Option<String>,
        #[arg(long)]
        verifier: Option<PathBuf>,
        #[arg(long = "verifier-arg")]
        verifier_args: Vec<String>,
        #[arg(long = "allowed-file")]
        allowed_files: Vec<String>,
        #[arg(long = "worker")]
        workers: Vec<String>,
        #[arg(long, default_value_t = false)]
        allow_test_edits: bool,
        #[arg(long, default_value_t = false)]
        yes: bool,
        #[arg(long, default_value_t = false)]
        low_spec: bool,
        #[arg(long, default_value_t = false)]
        probe_only: bool,
    },
    #[command(hide = true)]
    IntegrationPrepare {
        task: String,
        #[arg(long)]
        worktree: bool,
    },
    #[command(hide = true)]
    IntegrationShow { task: String },
    #[command(hide = true)]
    IntegrationApply {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        digest: String,
    },
    #[command(hide = true)]
    IntegrationRollback {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        digest: String,
    },
    #[command(name = "orchestrate-prepare", hide = true)]
    OrchestratePrepare {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        config: PathBuf,
    },
    #[command(name = "orchestrate-list", hide = true)]
    OrchestrateList,
    #[command(name = "orchestrate-show", hide = true)]
    OrchestrateShow {
        task: String,
        #[arg(long)]
        summary: bool,
    },
    #[command(name = "orchestrate-events", hide = true)]
    OrchestrateEvents { task: String },
    #[command(name = "orchestrate-approve", hide = true)]
    OrchestrateApprove {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        digest: String,
    },
    #[command(name = "orchestrate-run", hide = true)]
    OrchestrateRun {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    #[command(name = "orchestrate-cancel", hide = true)]
    OrchestrateCancel {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    #[command(name = "orchestrate-reconcile", hide = true)]
    OrchestrateReconcile {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    #[command(name = "orchestrate-review", hide = true)]
    OrchestrateReview {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        digest: String,
        #[arg(long)]
        accept: bool,
    },
    #[command(name = "agent-create", hide = true)]
    AgentCreate {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        cursor_node: PathBuf,
        #[arg(long)]
        cursor_index_js: PathBuf,
    },
    #[command(name = "agent-create-codex", hide = true)]
    AgentCreateCodex {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        codex_executable: PathBuf,
        #[arg(long)]
        codex_home: PathBuf,
    },
    #[command(name = "agent-create-agy", hide = true)]
    AgentCreateAgy {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        agy_executable: PathBuf,
    },
    #[command(name = "agent-create-grok", hide = true)]
    AgentCreateGrok {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        grok_executable: PathBuf,
    },
    #[command(name = "agent-list", hide = true)]
    AgentList,
    #[command(name = "agent-show", hide = true)]
    AgentShow { task: String },
    #[command(name = "agent-approve", hide = true)]
    AgentApprove {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        digest: String,
    },
    #[command(name = "agent-run", hide = true)]
    AgentRun {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    #[command(name = "agent-cancel", hide = true)]
    AgentCancel {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    #[command(name = "agent-review", hide = true)]
    AgentReview {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        digest: String,
        #[arg(long)]
        accept: bool,
    },
    #[command(name = "agent-reconcile", hide = true)]
    AgentReconcile {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    #[command(name = "agent-preset-create", hide = true)]
    AgentPresetCreate {
        #[arg(long)]
        name: String,
        #[arg(long)]
        repository: PathBuf,
        #[arg(long)]
        model: String,
        #[arg(long)]
        cursor_node: Option<PathBuf>,
        #[arg(long)]
        cursor_index_js: Option<PathBuf>,
        #[arg(long)]
        codex_executable: Option<PathBuf>,
        #[arg(long)]
        codex_home: Option<PathBuf>,
        #[arg(long)]
        agy_executable: Option<PathBuf>,
        #[arg(long)]
        grok_executable: Option<PathBuf>,
        #[arg(long)]
        local_executable: Option<PathBuf>,
        #[arg(long)]
        local_endpoint: Option<String>,
        #[arg(long, value_delimiter = ',')]
        allowed_files: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        verification_files: Vec<String>,
        #[arg(long)]
        verify_executable: PathBuf,
        #[arg(long, value_delimiter = ',')]
        verify_args: Vec<String>,
        #[arg(long, default_value_t = 120_000)]
        generation_timeout_ms: u64,
        #[arg(long)]
        generation_idle_timeout_ms: Option<u64>,
        #[arg(long, default_value_t = 30_000)]
        verification_timeout_ms: u64,
    },
    #[command(name = "agent-preset-list", hide = true)]
    AgentPresetList,
    #[command(name = "agent-preset-show", hide = true)]
    AgentPresetShow { name: String },
    #[command(name = "agent-preset-delete", hide = true)]
    AgentPresetDelete { name: String },
    #[command(name = "agent-preset-routing", hide = true)]
    AgentPresetRouting {
        name: String,
        #[arg(long)]
        tier: Option<String>,
        #[arg(long, value_delimiter = ',')]
        allowed_models: Vec<String>,
    },
    #[command(hide = true)]
    Board,
    #[command(name = "ui-serve", hide = true)]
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
    #[command(name = "sessions-list", hide = true)]
    SessionsList,
    #[command(name = "sessions-revoke", hide = true)]
    SessionsRevoke { id: String },
    #[command(name = "sessions-revoke-all", hide = true)]
    SessionsRevokeAll,
    #[command(name = "board-show", hide = true)]
    BoardShow {
        task: String,
        #[arg(long)]
        no_preview: bool,
        #[arg(long, default_value_t = 1024)]
        preview_bytes: usize,
    },
    #[command(name = "board-approve", hide = true)]
    BoardApprove {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        digest: String,
    },
    #[command(name = "board-run", hide = true)]
    BoardRun {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    #[command(name = "board-cancel", hide = true)]
    BoardCancel {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    #[command(name = "board-reconcile", hide = true)]
    BoardReconcile {
        task: String,
        #[arg(long)]
        revision: u64,
    },
    #[command(name = "board-review", hide = true)]
    BoardReview {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        digest: String,
        #[arg(long)]
        accept: bool,
        #[arg(long = "comment", value_parser = parse_review_comment)]
        comments: Vec<ReviewComment>,
    },
    #[command(name = "board-retry", hide = true)]
    BoardRetry {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        reset: bool,
        #[arg(long)]
        from_step: Option<usize>,
        #[arg(long)]
        extra_steps: Option<usize>,
        #[arg(long)]
        guidance: Option<String>,
        #[arg(long)]
        run: bool,
    },
    #[command(name = "board-depend", hide = true)]
    BoardDepend {
        task: String,
        #[arg(long = "on")]
        on: String,
    },
    #[command(name = "board-leases", hide = true)]
    BoardLeases,
    #[command(name = "board-leases-acknowledge", hide = true)]
    BoardLeasesAcknowledge {
        #[arg(long)]
        resource: String,
        #[arg(long)]
        reason: String,
    },
    #[command(name = "board-delete", hide = true)]
    BoardDelete { task: String },
    #[command(name = "board-clear", hide = true)]
    BoardClear {
        #[arg(long, value_enum, default_value = "failed")]
        scope: ClearScope,
    },
    #[command(name = "policy-create", hide = true)]
    PolicyCreate {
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
    #[command(name = "policy-show", hide = true)]
    PolicyShow { policy: String },
    #[command(name = "policy-revoke", hide = true)]
    PolicyRevoke {
        policy: String,
        #[arg(long)]
        reason: String,
    },
    #[command(name = "grant-create", hide = true)]
    GrantCreate {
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
    #[command(name = "grant-list", hide = true)]
    GrantList,
    #[command(name = "grant-show", hide = true)]
    GrantShow { grant: String },
    #[command(name = "grant-revoke", hide = true)]
    GrantRevoke {
        grant: String,
        #[arg(long)]
        reason: String,
    },
    #[command(name = "enrollment-create", hide = true)]
    EnrollmentCreate {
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
    #[command(name = "enrollment-list", hide = true)]
    EnrollmentList,
    #[command(name = "enrollment-show", hide = true)]
    EnrollmentShow { client: String },
    #[command(name = "enrollment-revoke", hide = true)]
    EnrollmentRevoke {
        client: String,
        #[arg(long)]
        reason: String,
    },
    #[command(name = "enrollment-rotate-credential", hide = true)]
    EnrollmentRotateCredential {
        client: String,
        #[arg(long)]
        token_file: Option<PathBuf>,
    },
    #[command(name = "enrollment-effective-permissions", hide = true)]
    EnrollmentEffectivePermissions { client: String },
    #[command(name = "hold-my-beer", hide = true)]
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
    #[command(name = "global-stop", hide = true)]
    GlobalStop {
        #[arg(long)]
        reason: String,
    },
    #[command(name = "global-stop-status", hide = true)]
    GlobalStopStatus,
    #[command(name = "global-resume", hide = true)]
    GlobalResume {
        #[arg(long)]
        reason: String,
    },
    #[command(hide = true)]
    Capabilities,
    #[command(hide = true)]
    InferenceCreate {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        request: PathBuf,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        registry: Option<PathBuf>,
    },
    #[command(hide = true)]
    InferenceRun {
        job: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        one_turn: bool,
    },
    #[command(hide = true)]
    InferenceShow {
        job: String,
        #[arg(long)]
        summary: bool,
    },
    #[command(hide = true)]
    InferenceEvents { job: String },
    #[command(hide = true)]
    InferenceCancel {
        job: String,
        #[arg(long)]
        revision: u64,
    },
    #[command(hide = true)]
    InferenceReconcile {
        job: String,
        #[arg(long)]
        revision: u64,
    },
    #[command(hide = true)]
    InferenceRegistryImport {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        registry: PathBuf,
    },
    #[command(hide = true)]
    InferenceResources {
        #[arg(long)]
        config: PathBuf,
    },
    #[command(hide = true)]
    InferenceReleaseResource {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        resource: String,
        #[arg(long)]
        reason: String,
    },
    #[command(hide = true)]
    Register { path: PathBuf },
    #[command(hide = true)]
    Context {
        repository: String,
        objective: String,
        #[arg(long, default_value_t = 16384)]
        budget: usize,
    },
    #[command(hide = true)]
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
    #[command(hide = true)]
    List,
    #[command(hide = true)]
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
    #[command(hide = true)]
    Events { task: String },
    #[command(hide = true)]
    Revise {
        task: String,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        contents: String,
        #[arg(long, value_enum, default_value = "success")]
        outcome: FakeOutcome,
    },
    #[command(name = "analytics", hide = true)]
    Analytics,
}

pub fn handle(ctx: &CliContext, cmd: &LegacyCommands) -> Result<()> {
    match cmd {
        LegacyCommands::Board
        | LegacyCommands::BoardShow { .. }
        | LegacyCommands::BoardApprove { .. }
        | LegacyCommands::BoardRun { .. }
        | LegacyCommands::BoardCancel { .. }
        | LegacyCommands::BoardReconcile { .. }
        | LegacyCommands::BoardReview { .. }
        | LegacyCommands::BoardRetry { .. }
        | LegacyCommands::BoardDepend { .. }
        | LegacyCommands::BoardLeases
        | LegacyCommands::BoardLeasesAcknowledge { .. }
        | LegacyCommands::BoardDelete { .. }
        | LegacyCommands::BoardClear { .. }
        | LegacyCommands::IntegrationPrepare { .. }
        | LegacyCommands::IntegrationShow { .. }
        | LegacyCommands::IntegrationApply { .. }
        | LegacyCommands::IntegrationRollback { .. }
        | LegacyCommands::GlobalStop { .. }
        | LegacyCommands::GlobalStopStatus
        | LegacyCommands::GlobalResume { .. }
        | LegacyCommands::Capabilities => {}
        _ => ctx.ensure_local("legacy")?,
    }
    match cmd {
        LegacyCommands::AgentletImport { definition } => {
            helpers::run_agentlet_import(ctx, definition)
        }
        LegacyCommands::AgentletList => helpers::run_agentlet_list(ctx),
        LegacyCommands::AgentletShow { id, version } => {
            helpers::run_agentlet_show(ctx, id, *version)
        }
        LegacyCommands::AgentletBind {
            id,
            version,
            preset,
            name,
        } => helpers::run_agentlet_bind(ctx, id, *version, preset, name),
        LegacyCommands::WorkflowProfileCreate {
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
        LegacyCommands::WorkflowProfileList => helpers::run_profile_list(ctx),
        LegacyCommands::WorkflowProfileUpdate {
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
        LegacyCommands::WorkflowProfileTimeouts {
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
        LegacyCommands::WorkflowProfileDelete { name } => helpers::run_profile_delete(ctx, name),
        LegacyCommands::WorkflowCreate {
            profile,
            objective,
            acceptance,
            allowed_files,
            auto_scope,
            generation_timeout_ms,
            generation_idle_timeout_ms,
            verification_timeout_ms,
            require_clean,
        } => helpers::run_workflow_create(
            ctx,
            profile,
            objective,
            acceptance,
            allowed_files,
            *auto_scope,
            *generation_timeout_ms,
            *generation_idle_timeout_ms,
            *verification_timeout_ms,
            *require_clean,
        ),
        LegacyCommands::ReOnboard {
            name,
            low_spec,
            refresh_scope,
            refresh_verifier,
        } => {
            helpers::run_profile_reonboard(ctx, name, *low_spec, *refresh_scope, *refresh_verifier)
        }
        LegacyCommands::WorkflowShow { task } => helpers::run_workflow_show(ctx, task),
        LegacyCommands::AgentPresetSandbox {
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
        LegacyCommands::AgentPresetEnv { name, passthrough } => {
            helpers::run_preset_env(ctx, name, passthrough)
        }
        LegacyCommands::SandboxRequest {
            task,
            revision,
            level,
            reason,
        } => helpers::run_sandbox_request(ctx, task, *revision, level, reason),
        LegacyCommands::RaceCreate {
            presets,
            objective,
            acceptance,
        } => helpers::run_race_create(ctx, presets, objective, acceptance),
        LegacyCommands::RaceApprove { race, digest } => {
            helpers::run_race_approve(ctx, race, digest)
        }
        LegacyCommands::RaceRun { race } => helpers::run_race_run(ctx, race),
        LegacyCommands::RaceShow { race } => helpers::run_race_show(ctx, race),
        LegacyCommands::RacePick { race, task, digest } => {
            helpers::run_race_pick(ctx, race, task, digest)
        }
        LegacyCommands::DeliverCommit {
            task,
            digest,
            branch,
            message_file,
        } => {
            helpers::run_deliver_commit(ctx, task, digest, branch.as_deref(), message_file.as_ref())
        }
        LegacyCommands::DeliverPush { task, remote } => {
            helpers::run_deliver_push(ctx, task, remote)
        }
        LegacyCommands::DeliverPr {
            task,
            base,
            ready,
            gh,
        } => helpers::run_deliver_pr(ctx, task, base.as_deref(), *ready, gh),
        LegacyCommands::DeliverShow { task } => helpers::run_deliver_show(ctx, task),
        LegacyCommands::WorkflowPlanExport { task, out } => {
            helpers::run_workflow_plan_export(ctx, task, out.as_ref())
        }
        LegacyCommands::WorkflowPlanImport {
            task,
            revision,
            file,
            source,
        } => helpers::run_workflow_plan_import(ctx, task, *revision, file, source),
        LegacyCommands::Onboard {
            repo,
            name,
            model,
            endpoint,
            verifier,
            verifier_args,
            allowed_files,
            workers,
            allow_test_edits,
            yes,
            low_spec,
            probe_only,
        } => helpers::run_onboard(
            ctx,
            repo,
            name.as_deref(),
            model.as_deref(),
            endpoint.as_deref(),
            verifier.as_ref(),
            verifier_args,
            allowed_files,
            workers,
            *allow_test_edits,
            *yes,
            *low_spec,
            *probe_only,
        ),
        LegacyCommands::IntegrationPrepare { task, worktree } => {
            helpers::run_integration_prepare(ctx, task, *worktree)
        }
        LegacyCommands::IntegrationShow { task } => helpers::run_integration_show(ctx, task),
        LegacyCommands::IntegrationApply {
            task,
            revision,
            digest,
        } => helpers::run_integration_apply_or_rollback(ctx, task, *revision, digest, false),
        LegacyCommands::IntegrationRollback {
            task,
            revision,
            digest,
        } => helpers::run_integration_apply_or_rollback(ctx, task, *revision, digest, true),
        LegacyCommands::OrchestratePrepare { spec, config } => {
            helpers::run_orchestrate(ctx, OrchestrateAction::Prepare { spec, config })
        }
        LegacyCommands::OrchestrateList => helpers::run_orchestrate(ctx, OrchestrateAction::List),
        LegacyCommands::OrchestrateShow { task, summary } => helpers::run_orchestrate(
            ctx,
            OrchestrateAction::Show {
                task,
                summary: *summary,
            },
        ),
        LegacyCommands::OrchestrateEvents { task } => {
            helpers::run_orchestrate(ctx, OrchestrateAction::Events { task })
        }
        LegacyCommands::OrchestrateApprove {
            task,
            revision,
            digest,
        } => helpers::run_orchestrate(
            ctx,
            OrchestrateAction::Approve {
                task,
                revision: *revision,
                digest,
            },
        ),
        LegacyCommands::OrchestrateRun { task, revision } => helpers::run_orchestrate(
            ctx,
            OrchestrateAction::Run {
                task,
                revision: *revision,
            },
        ),
        LegacyCommands::OrchestrateCancel { task, revision } => helpers::run_orchestrate(
            ctx,
            OrchestrateAction::Cancel {
                task,
                revision: *revision,
            },
        ),
        LegacyCommands::OrchestrateReconcile { task, revision } => helpers::run_orchestrate(
            ctx,
            OrchestrateAction::Reconcile {
                task,
                revision: *revision,
            },
        ),
        LegacyCommands::OrchestrateReview {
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
        LegacyCommands::AgentCreate {
            spec,
            cursor_node,
            cursor_index_js,
        } => helpers::run_agent_create(ctx, spec, cursor_node, cursor_index_js),
        LegacyCommands::AgentCreateCodex {
            spec,
            codex_executable,
            codex_home,
        } => helpers::run_agent_create_codex(ctx, spec, codex_executable, codex_home),
        LegacyCommands::AgentCreateAgy {
            spec,
            agy_executable,
        } => helpers::run_agent_create_agy(ctx, spec, agy_executable),
        LegacyCommands::AgentCreateGrok {
            spec,
            grok_executable,
        } => helpers::run_agent_create_grok(ctx, spec, grok_executable),
        LegacyCommands::AgentList => helpers::run_agent_list(ctx),
        LegacyCommands::AgentShow { task } => helpers::run_agent_show(ctx, task),
        LegacyCommands::AgentApprove {
            task,
            revision,
            digest,
        } => helpers::run_agent_approve(ctx, task, *revision, digest),
        LegacyCommands::AgentRun { task, revision } => helpers::run_agent_run(ctx, task, *revision),
        LegacyCommands::AgentCancel { task, revision } => {
            helpers::run_agent_cancel(ctx, task, *revision)
        }
        LegacyCommands::AgentReview {
            task,
            revision,
            digest,
            accept,
        } => helpers::run_agent_review(ctx, task, *revision, digest, *accept),
        LegacyCommands::AgentReconcile { task, revision } => {
            helpers::run_agent_reconcile(ctx, task, *revision)
        }
        LegacyCommands::AgentPresetCreate {
            name,
            repository,
            model,
            cursor_node,
            cursor_index_js,
            codex_executable,
            codex_home,
            agy_executable,
            grok_executable,
            local_executable,
            local_endpoint,
            allowed_files,
            verification_files,
            verify_executable,
            verify_args,
            generation_timeout_ms,
            generation_idle_timeout_ms,
            verification_timeout_ms,
        } => helpers::run_preset_create(
            ctx,
            name,
            repository,
            model,
            cursor_node.as_ref(),
            cursor_index_js.as_ref(),
            codex_executable.as_ref(),
            codex_home.as_ref(),
            agy_executable.as_ref(),
            grok_executable.as_ref(),
            local_executable.as_ref(),
            local_endpoint.as_deref(),
            allowed_files,
            verification_files,
            verify_executable,
            verify_args,
            *generation_timeout_ms,
            *generation_idle_timeout_ms,
            *verification_timeout_ms,
        ),
        LegacyCommands::AgentPresetList => helpers::run_preset_list(ctx),
        LegacyCommands::AgentPresetShow { name } => helpers::run_preset_show(ctx, name),
        LegacyCommands::AgentPresetDelete { name } => helpers::run_preset_delete(ctx, name),
        LegacyCommands::AgentPresetRouting {
            name,
            tier,
            allowed_models,
        } => helpers::run_preset_routing(ctx, name, tier.as_deref(), allowed_models),
        LegacyCommands::Board => helpers::run_board(ctx),
        LegacyCommands::UiServe {
            assets,
            bind,
            port,
            allow_insecure_lan,
        } => helpers::run_ui_serve(ctx, assets, *bind, *port, *allow_insecure_lan),
        LegacyCommands::SessionsList => helpers::run_sessions_list(ctx),
        LegacyCommands::SessionsRevoke { id } => helpers::run_sessions_revoke(ctx, id),
        LegacyCommands::SessionsRevokeAll => helpers::run_sessions_revoke_all(ctx),
        LegacyCommands::BoardShow {
            task,
            no_preview,
            preview_bytes,
        } => helpers::run_board_show(ctx, task, *no_preview, *preview_bytes),
        LegacyCommands::BoardApprove {
            task,
            revision,
            digest,
        } => helpers::run_board_approve(ctx, task, *revision, digest),
        LegacyCommands::BoardRun { task, revision } => helpers::run_board_run(ctx, task, *revision),
        LegacyCommands::BoardCancel { task, revision } => {
            helpers::run_board_cancel(ctx, task, *revision)
        }
        LegacyCommands::BoardReconcile { task, revision } => {
            helpers::run_board_reconcile(ctx, task, *revision)
        }
        LegacyCommands::BoardReview {
            task,
            revision,
            digest,
            accept,
            comments,
        } => helpers::run_board_review(ctx, task, *revision, digest, *accept, comments.clone()),
        LegacyCommands::BoardRetry {
            task,
            revision,
            reset,
            from_step,
            extra_steps,
            guidance,
            run,
        } => helpers::run_board_retry(
            ctx,
            task,
            *revision,
            *reset,
            *from_step,
            *extra_steps,
            guidance.clone(),
            *run,
        ),
        LegacyCommands::BoardDepend { task, on } => helpers::run_board_depend(ctx, task, on),
        LegacyCommands::BoardLeases => helpers::run_board_leases(ctx),
        LegacyCommands::BoardLeasesAcknowledge { resource, reason } => {
            helpers::run_board_leases_ack(ctx, resource, reason)
        }
        LegacyCommands::BoardDelete { task } => helpers::run_board_delete(ctx, task),
        LegacyCommands::BoardClear { scope } => helpers::run_board_clear(ctx, *scope),
        LegacyCommands::PolicyCreate {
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
        LegacyCommands::PolicyShow { policy } => helpers::run_policy_show(ctx, policy),
        LegacyCommands::PolicyRevoke { policy, reason } => {
            helpers::run_policy_revoke(ctx, policy, reason)
        }
        LegacyCommands::GrantCreate {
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
        LegacyCommands::GrantList => helpers::run_grant_list(ctx),
        LegacyCommands::GrantShow { grant } => helpers::run_grant_show(ctx, grant),
        LegacyCommands::GrantRevoke { grant, reason } => {
            helpers::run_grant_revoke(ctx, grant, reason)
        }
        LegacyCommands::EnrollmentCreate {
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
        LegacyCommands::EnrollmentList => helpers::run_spark_list(ctx),
        LegacyCommands::EnrollmentShow { client } => helpers::run_spark_show(ctx, client),
        LegacyCommands::EnrollmentRevoke { client, reason } => {
            helpers::run_spark_revoke(ctx, client, reason)
        }
        LegacyCommands::EnrollmentRotateCredential { client, token_file } => {
            helpers::run_spark_rotate(ctx, client, token_file.as_ref())
        }
        LegacyCommands::EnrollmentEffectivePermissions { client } => {
            helpers::run_spark_permissions(ctx, client)
        }
        LegacyCommands::HoldMyBeer {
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
        LegacyCommands::GlobalStop { reason } => helpers::run_global_stop(ctx, reason),
        LegacyCommands::GlobalStopStatus => helpers::run_global_stop_status(ctx),
        LegacyCommands::GlobalResume { reason } => helpers::run_global_resume(ctx, reason),
        LegacyCommands::Capabilities => helpers::run_capabilities(),
        LegacyCommands::InferenceCreate {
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
        LegacyCommands::InferenceRun {
            job,
            revision,
            target,
            one_turn,
        } => helpers::run_inference_run(ctx, job, *revision, target.as_deref(), *one_turn),
        LegacyCommands::InferenceShow { job, summary } => {
            helpers::run_inference_show(ctx, job, *summary)
        }
        LegacyCommands::InferenceEvents { job } => helpers::run_inference_events(ctx, job),
        LegacyCommands::InferenceCancel { job, revision } => {
            helpers::run_inference_cancel(ctx, job, *revision)
        }
        LegacyCommands::InferenceReconcile { job, revision } => {
            helpers::run_inference_reconcile(ctx, job, *revision)
        }
        LegacyCommands::InferenceRegistryImport { config, registry } => {
            helpers::run_inference_registry_import(ctx, config, registry)
        }
        LegacyCommands::InferenceResources { config } => helpers::run_inference_resources(config),
        LegacyCommands::InferenceReleaseResource {
            config,
            resource,
            reason,
        } => helpers::run_inference_release_resource(ctx, config, resource, reason),
        LegacyCommands::Register { path } => {
            helpers::run_store(ctx, StoreAction::Register { path })
        }
        LegacyCommands::Context {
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
        LegacyCommands::Create {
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
        LegacyCommands::List => helpers::run_store(ctx, StoreAction::List),
        LegacyCommands::CreateCodex {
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
        LegacyCommands::Events { task } => helpers::run_store(ctx, StoreAction::Events { task }),
        LegacyCommands::Revise {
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
        LegacyCommands::Analytics => helpers::run_analytics(ctx),
    }
}
