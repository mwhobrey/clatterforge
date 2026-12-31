//! Shared CLI context, renderers, parsers, and single-copy domain operations used by
//! `daily`, `groups`, and `legacy` subcommands.

use crate::{
    agent_preset::{AgentPreset, AgentPresets},
    agentlet::{Agentlets, Definition as AgentletDefinition},
    agents::{
        AgentBackend, AgentSpec, Agents, AgyAgentPolicy, CursorAgentPolicy, GrokAgentPolicy,
        LocalAgentPolicy, ModelTier,
    },
    authorization::{ExecutionMode, Grant, Grants, Operation},
    autonomy::{
        Policies, Policy, RealPolicyAuthorization, RealPolicyAuthorizationShared,
        run as hold_my_beer_run,
    },
    cli::{
        output::{Printer, print_pretty_json},
        transport::{ExitCode, ExitError, ForgeClient, ensure_local_only_allowed},
    },
    cli_config::{self, CliConfig},
    codex::{CodexPolicy, Executable, PinnedCommand},
    context::prepare,
    council::Councils,
    delivery::Deliveries,
    enrollment::{self, Enrollment, EnrollmentOperation, Enrollments},
    execution::{CodexEngine, ExecutionEngine},
    inference::{
        config::{Config, Registry, read_json},
        jobs,
        state::{Coordinator, JobStatus, JobStore},
        types::Request,
    },
    process::ExecutionPolicy,
    race::Races,
    repository::Repository,
    routing_metrics::RoutingMetricsStore,
    sandbox::{SandboxBackend, SandboxLevel, SandboxPolicy},
    service::TaskService,
    sessions::Sessions,
    stop::{GlobalStop, StopState},
    store::{CodexRequest, FakeOutcome, ReviewComment, Status, Store, Task},
    workflow::{TimeoutOverrides, Workflows},
};
use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct CliContext {
    pub invoked_name: String,
    pub state: PathBuf,
    pub state_source: crate::runner::StateSource,
    pub url: Option<String>,
    pub remote: Option<String>,
    pub local: bool,
    pub by: Option<String>,
    pub json: bool,
    pub no_color: bool,
    pub config: CliConfig,
    pub printer: Printer,
}

impl CliContext {
    pub fn require_by(&self) -> Result<&str> {
        let actor = self
            .by
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("--by <ACTOR> is required")?;
        Ok(actor)
    }

    pub fn resolve_actor(&self, cwd: &Path) -> Result<String> {
        Ok(cli_config::resolve_actor(self.by.as_deref(), &self.config, cwd)?.name)
    }

    pub fn client(&self) -> Result<ForgeClient> {
        ForgeClient::connect(
            &self.state,
            &self.config,
            self.url.as_deref(),
            self.remote.as_deref(),
            self.local,
        )
    }

    pub fn client_with_timeout(&self, timeout: std::time::Duration) -> Result<ForgeClient> {
        ForgeClient::connect_with_timeout(
            &self.state,
            &self.config,
            self.url.as_deref(),
            self.remote.as_deref(),
            self.local,
            timeout,
        )
    }

    pub fn ensure_local(&self, command_name: &str) -> Result<()> {
        let active_default = if self.local {
            None
        } else {
            self.config.default_remote.as_deref()
        };
        ensure_local_only_allowed(
            self.url.as_deref(),
            self.remote.as_deref().or(active_default),
            command_name,
        )
    }
}

pub fn parse_review_comment(value: &str) -> std::result::Result<ReviewComment, String> {
    ReviewComment::from_anchor_text(value).map_err(|e| e.to_string())
}

pub fn parse_operations(values: &[String]) -> Result<Vec<Operation>> {
    values
        .iter()
        .map(|v| match v.trim() {
            "submit" => Ok(Operation::Submit),
            "approve" => Ok(Operation::Approve),
            "reject" => Ok(Operation::Reject),
            "resume" => Ok(Operation::Resume),
            "cancel" => Ok(Operation::Cancel),
            other => bail!(
                "unknown operation '{other}' - expected one of submit,approve,reject,resume,cancel"
            ),
        })
        .collect()
}

pub fn parse_enrollment_operations(values: &[String]) -> Result<Vec<EnrollmentOperation>> {
    values
        .iter()
        .map(|v| match v.trim() {
            "inspect" => Ok(EnrollmentOperation::Inspect),
            "submit" => Ok(EnrollmentOperation::Submit),
            "approve" => Ok(EnrollmentOperation::Approve),
            "reject" => Ok(EnrollmentOperation::Reject),
            "resume" => Ok(EnrollmentOperation::Resume),
            "cancel" => Ok(EnrollmentOperation::Cancel),
            "attach" => Ok(EnrollmentOperation::Attach),
            other => bail!(
                "unknown operation '{other}' - expected one of inspect,submit,approve,reject,resume,cancel,attach"
            ),
        })
        .collect()
}

pub fn print_task(store: &Store, task: &Task) -> Result<()> {
    print_pretty_json(&serde_json::json!({
        "task": task,
        "assignment_digest": task.assignment.digest()?,
        "evidence_digest": if task.attempts.is_empty() { None } else { Some(store.evidence_digest(task)?) },
        "process_sandbox": false
    }))
}

pub fn render_policy(policy: &Policy) -> String {
    let state = policy.state(crate::now());
    let mut out = format!("policy {}  [{:?}]\n", policy.id, state);
    out.push_str(&format!("version:    {}\n", policy.version));
    out.push_str(&format!("repository: {}\n", policy.repository_id));
    out.push_str(&format!(
        "created:    by {} at {} (ms epoch)\n",
        policy.created_by, policy.created_at
    ));
    out.push_str(&format!("expires:    {} (ms epoch)\n", policy.expires_at));
    out.push_str(&format!("max tasks:  {}\n", policy.max_tasks));
    if let Some(reason) = &policy.revoked_reason {
        out.push_str(&format!(
            "revoked:    by {} - {reason}\n",
            policy.revoked_by.as_deref().unwrap_or("?")
        ));
    }
    if !policy.real_tasks.is_empty() {
        out.push_str("real tasks (local-changes-v1):\n");
        for task in &policy.real_tasks {
            out.push_str(&format!(
                "  - {}  task={}\n",
                task.spec.objective,
                task.task_id.as_deref().unwrap_or("(not dispatched)")
            ));
        }
        return out;
    }
    out.push_str("experiments:\n");
    for experiment in &policy.experiments {
        out.push_str(&format!(
            "  - {}  task={}\n",
            experiment.objective,
            experiment.task_id.as_deref().unwrap_or("(not dispatched)")
        ));
    }
    out
}

pub fn render_agent_preset(preset: &AgentPreset) -> String {
    let mut out = format!("agent preset '{}'\n", preset.name);
    if let Some(agentlet) = &preset.agentlet {
        out.push_str(&format!(
            "agentlet:     {} v{} ({:?}, required review: {})\npurpose:      {}\ninstructions:  {}\n",
            agentlet.id,
            agentlet.version,
            agentlet.capability,
            agentlet.completion_gate,
            agentlet.purpose,
            agentlet.instructions
        ));
    }
    out.push_str(&format!("repository:   {}\n", preset.repository.display()));
    out.push_str(&format!(
        "backend:      {} (model: {}, tier: {})\n",
        preset.backend.target(),
        preset.backend.model(),
        preset.effective_tier().as_str()
    ));
    out.push_str(&format!(
        "allowed models:     {}\n",
        if preset.allowed_models.is_empty() {
            "(live CLI catalog / default)".to_string()
        } else {
            preset.allowed_models.join(", ")
        }
    ));
    if preset.context_limit.is_some() || preset.output_limit.is_some() {
        out.push_str(&format!(
            "window limits:      context={:?}, output={:?}\n",
            preset.context_limit, preset.output_limit
        ));
    }
    out.push_str(&format!(
        "allowed files:      {}\n",
        preset.allowed_files.join(", ")
    ));
    out.push_str(&format!(
        "verification files: {}\n",
        preset.verification_files.join(", ")
    ));
    out.push_str(&format!(
        "verifier:     {} {}\n",
        preset.verify_executable.display(),
        preset.verify_args.join(" ")
    ));
    out.push_str(&format!(
        "timeouts:     generation {}ms, verification {}ms\n",
        preset.generation_timeout_ms, preset.verification_timeout_ms
    ));
    if let Some(idle) = preset.generation_idle_timeout_ms {
        out.push_str(&format!(
            "generation inactivity limit: {idle}ms (does not extend the hard limit)\n"
        ));
    }
    out.push_str(&format!(
        "created:      by {} at {} (ms epoch)\n",
        preset.created_by, preset.created_at
    ));
    out
}

pub fn render_grant(grant: &Grant) -> String {
    let state = grant.state(crate::now());
    let mut out = format!("grant {}  [{:?}]\n", grant.id, state);
    out.push_str(&format!("version:     {}\n", grant.version));
    out.push_str(&format!("principal:   {}\n", grant.principal));
    out.push_str(&format!("repository:  {}\n", grant.repository_identity));
    out.push_str(&format!("backends:    {}\n", grant.backends.join(", ")));
    out.push_str(&format!(
        "operations:  {}\n",
        grant
            .operations
            .iter()
            .map(|o| o.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ));
    out.push_str(&format!("mode:        {:?}\n", grant.mode));
    out.push_str(&format!(
        "created:     by {} at {} (ms epoch)\n",
        grant.created_by, grant.created_at
    ));
    out.push_str(&format!("expires:     {} (ms epoch)\n", grant.expires_at));
    out.push_str(&format!(
        "max tasks:   {} (dispatched: {})\n",
        grant.max_tasks, grant.dispatched
    ));
    if let Some(reason) = &grant.revoked_reason {
        out.push_str(&format!(
            "revoked:     by {} - {reason}\n",
            grant.revoked_by.as_deref().unwrap_or("?")
        ));
    }
    out
}

pub fn render_enrollment(enrollment: &Enrollment) -> String {
    let mut out = format!(
        "enrollment {}  [{}]\n",
        enrollment.client_id,
        if enrollment.revoked {
            "Revoked"
        } else {
            "Active"
        }
    );
    out.push_str(&format!("version:      {}\n", enrollment.version));
    out.push_str(&format!("display name: {}\n", enrollment.display_name));
    out.push_str(&format!("client type:  {}\n", enrollment.client_type));
    out.push_str(&format!(
        "operations:   {}\n",
        enrollment
            .allowed_operations
            .iter()
            .map(|o| o.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ));
    out.push_str(&format!(
        "repositories: {}\n",
        if enrollment.repository_scope.is_empty() {
            "(none)".to_string()
        } else {
            enrollment.repository_scope.join(", ")
        }
    ));
    out.push_str(&format!(
        "created:      by {} at {} (ms epoch)\n",
        enrollment.created_by, enrollment.created_at
    ));
    out.push_str(&format!(
        "credential:   created {} (ms epoch){}\n",
        enrollment.credential_created_at,
        enrollment
            .credential_rotated_at
            .map(|t| format!(", last rotated {t} (ms epoch)"))
            .unwrap_or_default()
    ));
    if let Some(reason) = &enrollment.revoked_reason {
        out.push_str(&format!(
            "revoked:      by {} at {} (ms epoch) - {reason}\n",
            enrollment.revoked_by.as_deref().unwrap_or("?"),
            enrollment
                .revoked_at
                .map(|a| a.to_string())
                .unwrap_or_else(|| "?".into())
        ));
    }
    out
}

pub fn emit_credential(token: &str, token_file: Option<&PathBuf>) -> Result<()> {
    match token_file {
        Some(path) => {
            std::fs::write(path, token)
                .with_context(|| format!("write credential to {}", path.display()))?;
            println!("credential written to {} (not printed)", path.display());
        }
        None => {
            println!("credential: {token}");
            println!("(save this now - it will not be shown again)");
        }
    }
    Ok(())
}

pub fn render_stop_state(state: &StopState) -> String {
    if state.stopped {
        format!(
            "global stop: ENGAGED\n  by:     {}\n  reason: {}\n  at:     {} (ms epoch)\n",
            state.by.as_deref().unwrap_or("?"),
            state.reason.as_deref().unwrap_or("?"),
            state
                .at
                .map(|a| a.to_string())
                .unwrap_or_else(|| "?".into())
        )
    } else {
        "global stop: not engaged\n".to_string()
    }
}

pub fn run_serve(
    ctx: &CliContext,
    bind: std::net::IpAddr,
    port: u16,
    ui_assets: Option<&PathBuf>,
    rotate_token: bool,
    allow_insecure_lan: bool,
) -> Result<()> {
    if let Some(warning) = crate::http_access::ensure_bind_allowed(bind, allow_insecure_lan)? {
        eprintln!("{warning}");
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(crate::serve::run_with_rotation(
        ctx.state.clone(),
        bind,
        port,
        ui_assets.cloned(),
        rotate_token,
    ))
}

pub fn run_ui_serve(
    ctx: &CliContext,
    assets: &Path,
    bind: std::net::IpAddr,
    port: u16,
    allow_insecure_lan: bool,
) -> Result<()> {
    if let Some(warning) = crate::http_access::ensure_bind_allowed(bind, allow_insecure_lan)? {
        eprintln!("{warning}");
    }
    let access = crate::http_access::AccessPolicy::load(&ctx.state)?;
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(crate::ui_server::run_with_options(
        assets.to_path_buf(),
        bind,
        port,
        access,
    ))
}

pub fn run_edge_gateway(port: u16, upstream: &str, timeout_ms: u64) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(crate::gateway::run(port, upstream.to_string(), timeout_ms))
}

pub fn run_mcp_serve(ctx: &CliContext) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(crate::mcp::run(ctx.state.clone()))
}

pub fn run_logs_tail(
    ctx: &CliContext,
    tail: usize,
    level: Option<&str>,
    event: Option<&str>,
    pretty: bool,
) -> Result<()> {
    let path = crate::logging::log_file_path(&ctx.state);
    let entries = crate::logging::read_recent_from_path(&path, tail, level, event)?;
    for entry in entries {
        if pretty || ctx.json {
            println!("{}", serde_json::to_string_pretty(&entry)?);
        } else {
            println!("{}", serde_json::to_string(&entry)?);
        }
    }
    Ok(())
}

pub fn run_analytics(ctx: &CliContext) -> Result<()> {
    let mut store = RoutingMetricsStore::open(&ctx.state)?;
    let board = store.scoreboard()?;
    let report = board.analytics_report();
    if ctx.json {
        return print_pretty_json(&report);
    }
    println!(
        "== CLI / Model Routing Analytics ({} attempts) ==",
        report.total_attempts
    );
    println!(
        "Tokens: in={} out={} cached={} thinking={}",
        report.total_input_tokens,
        report.total_output_tokens,
        report.total_cached_tokens,
        report.total_thinking_tokens
    );
    println!("\nBy Backend:");
    for b in &report.by_backend {
        println!(
            "  {:12} attempts={:<3} pass={:.0}% fail={} timeout={} quota={} acc={} exc={} redo={} avg={}ms weight={:+.2}",
            b.backend,
            b.attempts,
            b.pass_rate * 100.0,
            b.exec_failed + b.verify_failed,
            b.timed_out,
            b.quota_exhausted,
            b.accepted,
            b.exceptional,
            b.redone,
            b.avg_duration_ms,
            b.learned_weight
        );
    }
    println!("\nBy Model & Complexity:");
    for m in &report.by_pair_complexity {
        println!(
            "  {:10} {:24} {:10} attempts={:<3} pass={:.0}% acc={} exc={} fail={} timeout={} redo={} avg={}ms weight={:+.2}",
            m.backend,
            m.model,
            m.complexity.as_deref().unwrap_or("-"),
            m.attempts,
            m.pass_rate * 100.0,
            m.accepted,
            m.exceptional,
            m.exec_failed + m.verify_failed,
            m.timed_out,
            m.redone,
            m.avg_duration_ms,
            m.learned_weight
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run_onboard(
    ctx: &CliContext,
    repo: &Path,
    name: Option<&str>,
    model: Option<&str>,
    endpoint: Option<&str>,
    verifier: Option<&PathBuf>,
    verifier_args: &[String],
    allowed_files: &[String],
    workers: &[String],
    allow_test_edits: bool,
    yes: bool,
    low_spec: bool,
    probe_only: bool,
) -> Result<()> {
    use crate::onboard::{OnboardRequest, execute_onboard, probe_environment};

    let report = probe_environment(repo, endpoint)?;
    if probe_only {
        return print_pretty_json(&report);
    }

    if !ctx.json {
        println!("== CLATTERFORGE // CF SYSTEMS — Project Onboard Probe ==");
        println!("Repository: {}", report.repository.display());
        println!(
            "Git clean: {}",
            if report.git_clean {
                "yes"
            } else {
                "NO (uncommitted changes detected)"
            }
        );
        println!("Base commit: {}", report.git_base_commit);
        if let Some(branch) = &report.git_branch {
            println!("Branch: {branch}");
        }
        if let Some(v) = &report.detected_verifier {
            println!(
                "Detected verifier: {} (args: {:?}) [{}]",
                v.executable.display(),
                v.args,
                v.framework
            );
            if !report.additional_verifiers.is_empty() {
                let extras = report
                    .additional_verifiers
                    .iter()
                    .map(|av| format!("{} ({:?})", av.framework, av.args))
                    .collect::<Vec<_>>()
                    .join(", ");
                println!("Additional verifiers detected: {extras}");
            }
        } else {
            println!("Detected verifier: None");
        }
        println!(
            "Available routing engines: {}",
            if report.available_models.is_empty() {
                "builtin:router-v1 (0 MB footprint)".to_string()
            } else {
                report
                    .available_models
                    .iter()
                    .map(|m| {
                        if m.name == "builtin:router-v1" {
                            "builtin:router-v1 (0 MB host router)".to_string()
                        } else {
                            m.name.clone()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        );
        println!(
            "Detected coding CLIs: {}",
            report
                .detected_clis
                .iter()
                .map(|c| format!(
                    "{} ({})",
                    c.name,
                    if c.available { "ready" } else { "missing" }
                ))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    ensure!(
        report.git_clean || yes,
        "repository has uncommitted changes; commit or stash them before onboarding (or use --yes to override)"
    );

    let selected_model = model
        .map(str::to_string)
        .or_else(|| report.recommended_model.clone())
        .unwrap_or_else(|| "builtin:router-v1".into());

    let (verifier_exe, v_args, mut v_files) = if let Some(v_exe) = verifier {
        (
            v_exe.clone(),
            verifier_args.to_vec(),
            report.detected_verification_files.clone(),
        )
    } else if let Some(dv) = &report.detected_verifier {
        (
            dv.executable.clone(),
            dv.args.clone(),
            report.detected_verification_files.clone(),
        )
    } else {
        bail!("no test verifier detected; specify --verifier <path> and --verifier-arg <args>");
    };

    let profile_name = name.map(str::to_string).unwrap_or_else(|| {
        report
            .repository
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string()
    });

    if allow_test_edits {
        v_files.retain(|p| !report.detected_test_files.contains(p));
        ensure!(
            !v_files.is_empty(),
            "No protected verifier files remain. Disable --allow-test-edits to keep acceptance inputs protected."
        );
    }

    let final_allowed_files = if !allowed_files.is_empty() {
        allowed_files.to_vec()
    } else if !report.suggested_allowed_files.is_empty() {
        if !ctx.json && report.total_source_files > report.suggested_allowed_files.len() {
            println!(
                "Note: repository has {} tracked source files; selecting top {} entrypoints/modules ({}) — pass --allowed-file to customize.",
                report.total_source_files,
                report.suggested_allowed_files.len(),
                report.suggested_allowed_files.join(", ")
            );
        }
        report.suggested_allowed_files.clone()
    } else {
        vec!["README.md".to_string()]
    };

    let actor = ctx.resolve_actor(&report.repository)?;
    let req = OnboardRequest {
        profile_name,
        repository_path: report.repository.clone(),
        model: selected_model.clone(),
        model_digest: None,
        endpoint: endpoint.map(str::to_string),
        verifier_executable: verifier_exe,
        verifier_args: v_args,
        verification_files: if v_files.is_empty() {
            vec!["Cargo.toml".into()]
        } else {
            v_files
        },
        allowed_files: final_allowed_files,
        workers: workers.to_vec(),
        allow_test_edits,
        low_spec,
        by: actor,
    };

    let profile = execute_onboard(&ctx.state, req)?;
    if ctx.json {
        return print_pretty_json(&profile);
    }

    println!(
        "\n[CF // NOMINAL] Onboarded project profile '{}'!",
        profile.name
    );
    println!("- Routing Engine: {selected_model}");
    println!("- Repository: {}", profile.repository.checkout.display());
    println!(
        "- Workers: {}",
        profile
            .workers
            .iter()
            .map(|w| format!(
                "{} ({}:{}, {:?} tier)",
                w.preset.name,
                w.preset.backend.target(),
                w.preset.backend.model(),
                w.preset.effective_tier()
            ))
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!("\nReady to prepare workflow with:");
    println!(
        "  {} new --profile {} \"<objective>\" --accept \"<criteria>\"",
        ctx.invoked_name, profile.name
    );
    Ok(())
}

// --- Group / Legacy shared handlers ---

pub fn run_sessions_list(ctx: &CliContext) -> Result<()> {
    let list = Sessions::open(&ctx.state)?.list_active()?;
    if ctx.json {
        print_pretty_json(&list)?;
    } else if list.is_empty() {
        println!("No active paired device sessions.");
    } else {
        for s in list {
            println!(
                "{}  principal={}  expires_at={}",
                s.id, s.principal, s.expires_at
            );
        }
    }
    Ok(())
}

pub fn run_sessions_revoke(ctx: &CliContext, id: &str) -> Result<()> {
    let revoked = Sessions::open(&ctx.state)?.revoke_by_id(id)?;
    println!("{}", serde_json::json!({"id": id, "revoked": revoked}));
    Ok(())
}

pub fn run_sessions_revoke_all(ctx: &CliContext) -> Result<()> {
    let revoked = Sessions::open(&ctx.state)?.revoke_all()?;
    println!("{}", serde_json::json!({"revoked": revoked}));
    Ok(())
}

pub fn run_agentlet_import(ctx: &CliContext, definition: &Path) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(
        &Agentlets::open(&ctx.state)?.import(AgentletDefinition::load(definition)?, by)?,
    )
}

pub fn run_agentlet_list(ctx: &CliContext) -> Result<()> {
    print_pretty_json(&Agentlets::open(&ctx.state)?.list()?)
}

pub fn run_agentlet_show(ctx: &CliContext, id: &str, version: u32) -> Result<()> {
    print_pretty_json(&Agentlets::open(&ctx.state)?.get(id, version)?)
}

pub fn run_agentlet_bind(
    ctx: &CliContext,
    id: &str,
    version: u32,
    preset: &str,
    name: &str,
) -> Result<()> {
    let by = ctx.require_by()?;
    let record = Agentlets::open(&ctx.state)?.get(id, version)?;
    print_pretty_json(&AgentPresets::open(&ctx.state)?.bind_agentlet(
        preset,
        name,
        record.definition,
        by,
    )?)
}

pub fn run_profile_create_or_update(
    ctx: &CliContext,
    update: bool,
    name: &str,
    config: &Path,
    workers: &[String],
    max_steps: usize,
    decision_timeout_ms: u64,
) -> Result<()> {
    let by = ctx.require_by()?;
    let workers = workers
        .iter()
        .map(|v| {
            v.split_once('=')
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
                .context("worker must be NAME=PURPOSE")
        })
        .collect::<Result<Vec<_>>>()?;
    let workflows = Workflows::open(&ctx.state)?;
    let profile = if update {
        workflows.upsert_profile(
            name.to_string(),
            Config::load(config)?,
            workers,
            max_steps,
            decision_timeout_ms,
            by.to_string(),
        )?
    } else {
        workflows.create_profile(
            name.to_string(),
            Config::load(config)?,
            workers,
            max_steps,
            decision_timeout_ms,
            by.to_string(),
        )?
    };
    print_pretty_json(&profile)
}

pub fn run_profile_list(ctx: &CliContext) -> Result<()> {
    print_pretty_json(&Workflows::open(&ctx.state)?.profiles()?)
}

pub fn run_profile_timeouts(
    ctx: &CliContext,
    name: &str,
    generation_timeout_ms: Option<u64>,
    generation_idle_timeout_ms: Option<u64>,
    verification_timeout_ms: Option<u64>,
    require_clean: Option<bool>,
) -> Result<()> {
    print_pretty_json(&Workflows::open(&ctx.state)?.update_profile_timeouts(
        name,
        TimeoutOverrides {
            generation_timeout_ms,
            generation_idle_timeout_ms,
            verification_timeout_ms,
            soft_timeouts: None,
            require_clean_checkout: require_clean,
        },
    )?)
}

pub fn run_profile_delete(ctx: &CliContext, name: &str) -> Result<()> {
    Workflows::open(&ctx.state)?.delete_profile(name)?;
    println!("deleted workflow profile '{name}'");
    Ok(())
}

pub fn run_profile_reonboard(
    ctx: &CliContext,
    name: &str,
    low_spec: Option<bool>,
    refresh_scope: bool,
    refresh_verifier: bool,
) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let actor = ctx.resolve_actor(&cwd)?;
    let mut cb = |_: &str, _: &str, _: u8, _: usize, _: usize| {};
    let profile = crate::onboard::reonboard_profile_with_options(
        &ctx.state,
        name,
        low_spec,
        refresh_scope,
        refresh_verifier,
        &actor,
        &crate::onboard::DiscoveryEnv::from_process(),
        &mut cb,
    )?;
    print_pretty_json(&profile)
}

#[allow(clippy::too_many_arguments)]
pub fn run_workflow_create(
    ctx: &CliContext,
    profile: &str,
    objective: &str,
    acceptance: &str,
    allowed_files: &[String],
    auto_scope: bool,
    generation_timeout_ms: Option<u64>,
    generation_idle_timeout_ms: Option<u64>,
    verification_timeout_ms: Option<u64>,
    require_clean: Option<bool>,
) -> Result<()> {
    let mut workflows = Workflows::open(&ctx.state)?;
    let scope = if !allowed_files.is_empty() {
        Some(allowed_files.to_vec())
    } else if auto_scope {
        let prof = workflows.profile(profile)?;
        let suggestion = crate::repo_index::suggest_files_for_objective(
            &ctx.state, &prof, objective, acceptance, 16,
        )?;
        if suggestion.matched.is_empty() || suggestion.merged_scope.is_empty() {
            None
        } else {
            Some(suggestion.merged_scope)
        }
    } else {
        None
    };
    let w = workflows.create_with_overrides(
        profile,
        objective.to_string(),
        acceptance.to_string(),
        scope,
        TimeoutOverrides {
            generation_timeout_ms,
            generation_idle_timeout_ms,
            verification_timeout_ms,
            soft_timeouts: None,
            require_clean_checkout: require_clean,
        },
    )?;
    print_pretty_json(&serde_json::json!({
        "assignment_digest": w.assignment.digest()?,
        "workflow": w
    }))
}

pub fn run_workflow_show(ctx: &CliContext, task: &str) -> Result<()> {
    print_pretty_json(&Workflows::open(&ctx.state)?.get(task)?)
}

pub fn run_workflow_plan_export(ctx: &CliContext, task: &str, out: Option<&PathBuf>) -> Result<()> {
    let pack = Workflows::open(&ctx.state)?.context_pack(task)?;
    match out {
        Some(path) => {
            std::fs::write(path, &pack)?;
            eprintln!("wrote {} bytes to {}", pack.len(), path.display());
        }
        None => print!("{pack}"),
    }
    Ok(())
}

pub fn run_workflow_plan_import(
    ctx: &CliContext,
    task: &str,
    revision: u64,
    file: &Path,
    source: &str,
) -> Result<()> {
    let by = ctx.require_by()?;
    let text = std::fs::read_to_string(file)
        .with_context(|| format!("read plan file {}", file.display()))?;
    print_pretty_json(&Workflows::open(&ctx.state)?.import_plan(task, revision, &text, by, source)?)
}

pub fn run_workflow_plan_decompose(
    ctx: &CliContext,
    task: &str,
    revision: Option<u64>,
    preset: &str,
    max_attempts: usize,
) -> Result<()> {
    let by = ctx.require_by()?;
    let mut workflows = Workflows::open(&ctx.state)?;
    let resolved_rev = match revision {
        Some(r) => r,
        None => workflows.get(task)?.revision,
    };
    let (wf, outcome) = workflows.decompose(task, resolved_rev, preset, max_attempts, by)?;
    if ctx.json {
        return print_pretty_json(&serde_json::json!({
            "workflow": wf,
            "assignment_digest": wf.assignment.digest()?,
            "outcome": outcome,
        }));
    }
    let digest = wf.assignment.digest()?;
    println!(
        "decomposed workflow {} (revision {}, digest {digest})",
        wf.id, wf.revision
    );
    if let Some(plan) = &wf.assignment.operator_plan {
        println!("\n{}", plan.text.trim());
    }
    println!(
        "\nNext: {} approve {} --revision {} --digest {} --by {:?}",
        ctx.invoked_name, wf.id, wf.revision, digest, by
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run_preset_create(
    ctx: &CliContext,
    name: &str,
    repository: &Path,
    model: &str,
    cursor_node: Option<&PathBuf>,
    cursor_index_js: Option<&PathBuf>,
    codex_executable: Option<&PathBuf>,
    codex_home: Option<&PathBuf>,
    agy_executable: Option<&PathBuf>,
    grok_executable: Option<&PathBuf>,
    local_executable: Option<&PathBuf>,
    local_endpoint: Option<&str>,
    allowed_files: &[String],
    verification_files: &[String],
    verify_executable: &Path,
    verify_args: &[String],
    generation_timeout_ms: u64,
    generation_idle_timeout_ms: Option<u64>,
    verification_timeout_ms: u64,
) -> Result<()> {
    let by = ctx.require_by()?;
    ensure!(
        local_endpoint.is_none() || local_executable.is_some(),
        "--local-endpoint requires --local-executable"
    );
    let backend = match (
        cursor_node,
        cursor_index_js,
        codex_executable,
        codex_home,
        agy_executable,
        grok_executable,
        local_executable,
    ) {
        (Some(node), Some(index_js), None, None, None, None, None) => AgentBackend::CursorAgent(
            CursorAgentPolicy::inspect(node, index_js, model.to_string())?,
        ),
        (None, None, Some(executable), Some(home), None, None, None) => {
            let verifier = PinnedCommand {
                executable: Executable::new(verify_executable)?,
                args: verify_args.to_vec(),
            };
            AgentBackend::Codex(CodexPolicy::inspect(
                executable,
                home,
                model.to_string(),
                verifier,
            )?)
        }
        (None, None, None, None, Some(executable), None, None) => {
            AgentBackend::Agy(AgyAgentPolicy::inspect(executable, model.to_string())?)
        }
        (None, None, None, None, None, Some(executable), None) => {
            AgentBackend::Grok(GrokAgentPolicy::inspect(executable, model.to_string())?)
        }
        (None, None, None, None, None, None, Some(executable)) => {
            AgentBackend::Local(LocalAgentPolicy::inspect(
                executable,
                local_endpoint
                    .map(str::to_string)
                    .unwrap_or_else(|| "http://127.0.0.1:11434".into()),
                model.to_string(),
                None,
            )?)
        }
        _ => bail!(
            "specify exactly one backend: --cursor-node + --cursor-index-js, --codex-executable + --codex-home, --agy-executable, --grok-executable, or --local-executable"
        ),
    };
    let preset = AgentPresets::open(&ctx.state)?.create(
        name,
        repository.to_path_buf(),
        backend,
        allowed_files.to_vec(),
        verification_files.to_vec(),
        verify_executable.to_path_buf(),
        verify_args.to_vec(),
        generation_timeout_ms,
        verification_timeout_ms,
        generation_idle_timeout_ms,
        by,
    )?;
    if ctx.json {
        print_pretty_json(&preset)
    } else {
        println!("{}", render_agent_preset(&preset));
        Ok(())
    }
}

pub fn run_preset_list(ctx: &CliContext) -> Result<()> {
    let presets = AgentPresets::open(&ctx.state)?.list()?;
    if ctx.json {
        print_pretty_json(&presets)?;
    } else if presets.is_empty() {
        println!("no agent presets");
    } else {
        for preset in &presets {
            println!("{}", render_agent_preset(preset));
        }
    }
    Ok(())
}

pub fn run_preset_show(ctx: &CliContext, name: &str) -> Result<()> {
    let preset = AgentPresets::open(&ctx.state)?.get(name)?;
    if ctx.json {
        print_pretty_json(&preset)
    } else {
        println!("{}", render_agent_preset(&preset));
        Ok(())
    }
}

pub fn run_preset_delete(ctx: &CliContext, name: &str) -> Result<()> {
    AgentPresets::open(&ctx.state)?.delete(name)?;
    println!("deleted agent preset '{name}'");
    Ok(())
}

pub fn run_preset_routing(
    ctx: &CliContext,
    name: &str,
    tier: Option<&str>,
    allowed_models: &[String],
) -> Result<()> {
    run_preset_routing_with_window(ctx, name, tier, allowed_models, None, None)
}

pub fn run_preset_routing_with_window(
    ctx: &CliContext,
    name: &str,
    tier: Option<&str>,
    allowed_models: &[String],
    context_limit: Option<u32>,
    output_limit: Option<u32>,
) -> Result<()> {
    let presets = AgentPresets::open(&ctx.state)?;
    let preset = if (context_limit.is_some() || output_limit.is_some())
        && tier.is_none()
        && allowed_models.is_empty()
    {
        presets.set_window(name, context_limit, output_limit)?
    } else {
        let parsed_tier = match tier.map(str::trim).filter(|t| !t.is_empty()) {
            None | Some("auto") | Some("none") => None,
            Some("local") => Some(ModelTier::Local),
            Some("fast") => Some(ModelTier::Fast),
            Some("standard") => Some(ModelTier::Standard),
            Some("frontier") => Some(ModelTier::Frontier),
            Some(other) => {
                bail!(
                    "unknown model tier '{other}'; expected one of: local, fast, standard, frontier"
                )
            }
        };
        let cleaned: Vec<String> = allowed_models
            .iter()
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty())
            .collect();
        let updated = presets.set_routing_policy(name, parsed_tier, cleaned)?;
        if context_limit.is_some() || output_limit.is_some() {
            presets.set_window(name, context_limit, output_limit)?
        } else {
            updated
        }
    };
    if ctx.json {
        print_pretty_json(&preset)
    } else {
        println!("{}", render_agent_preset(&preset));
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_preset_sandbox(
    ctx: &CliContext,
    name: &str,
    clear: bool,
    backend: &str,
    docker: Option<&PathBuf>,
    image: Option<&str>,
    command: &[String],
    user: &str,
    default_level: &str,
    ceiling: &str,
    env_passthrough: &[String],
    read_only_paths: &[PathBuf],
    memory_mb: u32,
    cpus: u32,
    pids: u32,
) -> Result<()> {
    let policy = if clear {
        None
    } else {
        let backend = match backend.trim().replace('-', "_").as_str() {
            "docker" => SandboxBackend::Docker {
                docker: Executable::new(docker.context("--docker is required")?)?,
                image: image.context("--image is required")?.to_string(),
                command: command.to_vec(),
                user: user.to_string(),
            },
            "app_container" => SandboxBackend::AppContainer { launcher: None },
            other => bail!("unknown sandbox backend {other:?}; use docker or app-container"),
        };
        Some(SandboxPolicy {
            backend,
            default_level: SandboxLevel::parse(default_level)?,
            ceiling: SandboxLevel::parse(ceiling)?,
            env_passthrough: env_passthrough.to_vec(),
            read_only_paths: read_only_paths.to_vec(),
            memory_mb,
            cpus,
            pids,
        })
    };
    print_pretty_json(&AgentPresets::open(&ctx.state)?.set_sandbox(name, policy)?)
}

pub fn run_preset_env(ctx: &CliContext, name: &str, passthrough: &[String]) -> Result<()> {
    print_pretty_json(
        &AgentPresets::open(&ctx.state)?.set_env_passthrough(name, passthrough.to_vec())?,
    )
}

pub fn run_sandbox_request(
    ctx: &CliContext,
    task: &str,
    revision: u64,
    level: &str,
    reason: &str,
) -> Result<()> {
    let by = ctx.require_by()?;
    let id = TaskService::open(&ctx.state)?.resolve(task)?;
    print_pretty_json(&Agents::open(&ctx.state)?.request_sandbox_level(
        &id,
        revision,
        SandboxLevel::parse(level)?,
        reason,
        by,
    )?)
}

pub fn run_race_create(
    ctx: &CliContext,
    presets: &[String],
    objective: &str,
    acceptance: &str,
) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(&Races::open(&ctx.state)?.create(presets, objective, acceptance, by)?)
}

pub fn run_race_approve(ctx: &CliContext, race: &str, digest: &str) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(&Races::open(&ctx.state)?.approve(race, digest, by)?)
}

pub fn run_race_run(ctx: &CliContext, race: &str) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(&Races::open(&ctx.state)?.run(race, by)?)
}

pub fn run_race_show(ctx: &CliContext, race: &str) -> Result<()> {
    print_pretty_json(&Races::open(&ctx.state)?.view(race)?)
}

pub fn run_race_pick(ctx: &CliContext, race: &str, task: &str, digest: &str) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(&Races::open(&ctx.state)?.pick(race, task, digest, by)?)
}

pub fn run_council_create(
    ctx: &CliContext,
    workflow: Option<&str>,
    task: Option<&str>,
    seats: &[String],
    rounds: u8,
) -> Result<()> {
    let by = ctx.require_by()?;
    let mut councils = Councils::open(&ctx.state)?;
    let council = match (workflow, task) {
        (Some(wf), None) => {
            let id = TaskService::open(&ctx.state)
                .and_then(|s| s.resolve(wf))
                .unwrap_or_else(|_| wf.to_string());
            councils.create_planning(&id, seats, rounds, by)?
        }
        (None, Some(t)) => {
            let id = TaskService::open(&ctx.state)
                .and_then(|s| s.resolve(t))
                .unwrap_or_else(|_| t.to_string());
            councils.create_review(&id, seats, rounds, by)?
        }
        _ => anyhow::bail!("specify exactly one of --workflow or --task"),
    };
    print_pretty_json(&council)
}

pub fn run_council_show(ctx: &CliContext, council: &str) -> Result<()> {
    print_pretty_json(&Councils::open(&ctx.state)?.view(council)?)
}

pub fn run_council_approve(ctx: &CliContext, council: &str, digest: &str) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(&Councils::open(&ctx.state)?.approve(council, digest, by)?)
}

pub fn run_council_run(ctx: &CliContext, council: &str) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(&Councils::open(&ctx.state)?.run(council, by)?)
}

pub fn run_council_promote(ctx: &CliContext, council: &str) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(&Councils::open(&ctx.state)?.promote(council, by)?)
}

pub fn run_council_reconcile(ctx: &CliContext, council: &str) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(&Councils::open(&ctx.state)?.reconcile(council, by)?)
}

pub fn run_council_close(ctx: &CliContext, council: &str) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(&Councils::open(&ctx.state)?.close(council, by)?)
}

pub fn run_council_retry_seat(ctx: &CliContext, council: &str, seat: &str) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(&Councils::open(&ctx.state)?.retry_seat(council, seat, by)?)
}

pub fn run_council_continue(ctx: &CliContext, council: &str, quorum: bool) -> Result<()> {
    anyhow::ensure!(
        quorum,
        "pass --quorum to explicitly continue with a reduced quorum"
    );
    let by = ctx.require_by()?;
    print_pretty_json(&Councils::open(&ctx.state)?.continue_with_quorum(council, by)?)
}

pub fn run_deliver_commit(
    ctx: &CliContext,
    task: &str,
    digest: &str,
    branch: Option<&str>,
    message_file: Option<&PathBuf>,
) -> Result<()> {
    let by = ctx.require_by()?;
    let message = message_file
        .map(|path| {
            std::fs::read_to_string(path)
                .with_context(|| format!("read message file {}", path.display()))
        })
        .transpose()?;
    let id = TaskService::open(&ctx.state)?.resolve(task)?;
    print_pretty_json(&Deliveries::open(&ctx.state)?.commit(
        &id,
        digest,
        branch,
        message.as_deref(),
        by,
    )?)
}

pub fn run_deliver_push(ctx: &CliContext, task: &str, remote: &str) -> Result<()> {
    let by = ctx.require_by()?;
    let id = TaskService::open(&ctx.state)?.resolve(task)?;
    print_pretty_json(&Deliveries::open(&ctx.state)?.push(&id, remote, by)?)
}

pub fn run_deliver_pr(
    ctx: &CliContext,
    task: &str,
    base: Option<&str>,
    ready: bool,
    gh: &Path,
) -> Result<()> {
    let by = ctx.require_by()?;
    let id = TaskService::open(&ctx.state)?.resolve(task)?;
    print_pretty_json(&Deliveries::open(&ctx.state)?.open_pr(&id, gh, base, ready, by)?)
}

pub fn run_deliver_show(ctx: &CliContext, task: &str) -> Result<()> {
    let id = TaskService::open(&ctx.state)?.resolve(task)?;
    print_pretty_json(&Deliveries::open(&ctx.state)?.get(&id)?)
}

pub fn run_integration_prepare(ctx: &CliContext, task: &str, worktree: bool) -> Result<()> {
    let by = ctx.require_by()?;
    print_pretty_json(&ctx.client()?.prepare_integration(
        task,
        by,
        if worktree {
            crate::integration::IntegrationTarget::Worktree
        } else {
            crate::integration::IntegrationTarget::Checkout
        },
    )?)
}

pub fn run_integration_show(ctx: &CliContext, task: &str) -> Result<()> {
    print_pretty_json(&ctx.client()?.detail(task, None)?.integration)
}

pub fn run_integration_apply_or_rollback(
    ctx: &CliContext,
    task: &str,
    revision: u64,
    digest: &str,
    rollback: bool,
) -> Result<()> {
    let by = ctx.require_by()?;
    let d = ctx
        .client()?
        .integrate(task, revision, digest, by, rollback)?;
    print_pretty_json(&d)?;
    ensure!(
        d.integration
            .as_ref()
            .is_some_and(|r| r.status == if rollback { "rolled_back" } else { "applied" }),
        "source integration needs attention; inspect its recorded state"
    );
    Ok(())
}

pub fn run_policy_create(
    ctx: &CliContext,
    repository: &str,
    max_tasks: usize,
    expires_in_ms: u64,
    experiments: Option<&PathBuf>,
    real_tasks: Option<&PathBuf>,
) -> Result<()> {
    let by = ctx.require_by()?;
    ensure!(
        experiments.is_some() != real_tasks.is_some(),
        "exactly one of --experiments or --real-tasks is required"
    );
    let policy = if let Some(real_tasks) = real_tasks {
        let authorization: RealPolicyAuthorization = read_json(real_tasks)?;
        Policies::open(&ctx.state)?.create_real(
            repository,
            by,
            max_tasks,
            crate::now() + expires_in_ms,
            RealPolicyAuthorizationShared {
                config: authorization.config,
                launcher: std::env::current_exe()?,
            },
            authorization.tasks,
        )?
    } else {
        let experiments = read_json(experiments.unwrap())?;
        Policies::open(&ctx.state)?.create(
            repository,
            by,
            max_tasks,
            crate::now() + expires_in_ms,
            experiments,
        )?
    };
    if ctx.json {
        print_pretty_json(&policy)
    } else {
        println!("{}", render_policy(&policy));
        Ok(())
    }
}

pub fn run_policy_show(ctx: &CliContext, policy: &str) -> Result<()> {
    let policy = Policies::open(&ctx.state)?.get(policy)?;
    if ctx.json {
        print_pretty_json(&policy)
    } else {
        println!("{}", render_policy(&policy));
        Ok(())
    }
}

pub fn run_policy_revoke(ctx: &CliContext, policy: &str, reason: &str) -> Result<()> {
    let by = ctx.require_by()?;
    let policy = Policies::open(&ctx.state)?.revoke(policy, by, reason)?;
    if ctx.json {
        print_pretty_json(&policy)
    } else {
        println!("{}", render_policy(&policy));
        Ok(())
    }
}

pub fn run_hold_my_beer(
    ctx: &CliContext,
    policy: &str,
    budget: usize,
    timeout_ms: u64,
    verification_timeout_ms: u64,
    log_bytes: usize,
) -> Result<()> {
    let mut execution = ExecutionPolicy::new(&std::env::current_exe()?)?;
    execution.timeout_ms = timeout_ms;
    execution.verification_timeout_ms = verification_timeout_ms;
    execution.log_bytes = log_bytes;
    let outcome = hold_my_beer_run(&ctx.state, policy, execution, budget)?;
    if ctx.json {
        print_pretty_json(&outcome)
    } else {
        println!("policy: {}", outcome.policy_id);
        println!("dispatched: {}", outcome.dispatched.len());
        for id in &outcome.dispatched {
            println!("  - {id}");
        }
        println!("stopped: {}", outcome.stopped);
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_grant_create(
    ctx: &CliContext,
    principal: &str,
    repository: &Path,
    backends: &[String],
    operations: &[String],
    hold_my_beer: bool,
    max_tasks: usize,
    expires_in_ms: u64,
) -> Result<()> {
    let by = ctx.require_by()?;
    ensure!(
        !backends.is_empty(),
        "--backends requires at least one value"
    );
    let identity = Repository::inspect(repository)?.identity;
    let operations = parse_operations(operations)?;
    let mode = if hold_my_beer {
        ExecutionMode::HoldMyBeer
    } else {
        ExecutionMode::Delegated
    };
    let grant = Grants::open(&ctx.state)?.create(
        principal,
        &identity,
        backends.to_vec(),
        operations,
        mode,
        by,
        max_tasks,
        crate::now() + expires_in_ms,
    )?;
    if ctx.json {
        print_pretty_json(&grant)
    } else {
        println!("{}", render_grant(&grant));
        Ok(())
    }
}

pub fn run_grant_list(ctx: &CliContext) -> Result<()> {
    let grants = Grants::open(&ctx.state)?.list()?;
    if ctx.json {
        print_pretty_json(&grants)?;
    } else if grants.is_empty() {
        println!("no grants");
    } else {
        for grant in &grants {
            println!("{}", render_grant(grant));
        }
    }
    Ok(())
}

pub fn run_grant_show(ctx: &CliContext, grant: &str) -> Result<()> {
    let grant = Grants::open(&ctx.state)?.get(grant)?;
    if ctx.json {
        print_pretty_json(&grant)
    } else {
        println!("{}", render_grant(&grant));
        Ok(())
    }
}

pub fn run_grant_revoke(ctx: &CliContext, grant: &str, reason: &str) -> Result<()> {
    let by = ctx.require_by()?;
    let grant = Grants::open(&ctx.state)?.revoke(grant, by, reason)?;
    if ctx.json {
        print_pretty_json(&grant)
    } else {
        println!("{}", render_grant(&grant));
        Ok(())
    }
}

pub fn run_spark_create(
    ctx: &CliContext,
    display_name: &str,
    client_type: &str,
    operations: &[String],
    repositories: &[PathBuf],
    token_file: Option<&PathBuf>,
) -> Result<()> {
    let by = ctx.require_by()?;
    let operations = parse_enrollment_operations(operations)?;
    let mut repository_scope = Vec::with_capacity(repositories.len());
    for repository in repositories {
        repository_scope.push(Repository::inspect(repository)?.identity);
    }
    let (enrollment, token) = Enrollments::open(&ctx.state)?.create(
        display_name,
        client_type,
        operations,
        repository_scope,
        by,
    )?;
    if ctx.json {
        match token_file {
            Some(path) => {
                std::fs::write(path, &token)
                    .with_context(|| format!("write credential to {}", path.display()))?;
                eprintln!("credential written to {} (not printed)", path.display());
                return print_pretty_json(&serde_json::json!({
                    "enrollment": enrollment,
                    "token_file": path,
                }));
            }
            None => {
                return print_pretty_json(&serde_json::json!({
                    "enrollment": enrollment,
                    "token": token,
                }));
            }
        }
    }
    println!("{}", render_enrollment(&enrollment));
    emit_credential(&token, token_file)
}

pub fn run_spark_list(ctx: &CliContext) -> Result<()> {
    let enrollments = Enrollments::open(&ctx.state)?.list()?;
    if ctx.json {
        print_pretty_json(&enrollments)?;
    } else if enrollments.is_empty() {
        println!("no enrollments");
    } else {
        for enrollment in &enrollments {
            println!("{}", render_enrollment(enrollment));
        }
    }
    Ok(())
}

pub fn run_spark_show(ctx: &CliContext, client: &str) -> Result<()> {
    let enrollment = Enrollments::open(&ctx.state)?.get(client)?;
    if ctx.json {
        print_pretty_json(&enrollment)
    } else {
        println!("{}", render_enrollment(&enrollment));
        Ok(())
    }
}

pub fn run_spark_revoke(ctx: &CliContext, client: &str, reason: &str) -> Result<()> {
    let by = ctx.require_by()?;
    let enrollment = Enrollments::open(&ctx.state)?.revoke(client, by, reason)?;
    if ctx.json {
        print_pretty_json(&enrollment)
    } else {
        println!("{}", render_enrollment(&enrollment));
        Ok(())
    }
}

pub fn run_spark_set_operations(
    ctx: &CliContext,
    client: &str,
    operations: &[String],
) -> Result<()> {
    let by = ctx.require_by()?;
    let operations = parse_enrollment_operations(operations)?;
    let enrollment = Enrollments::open(&ctx.state)?.set_operations(client, operations, by)?;
    if ctx.json {
        print_pretty_json(&enrollment)
    } else {
        println!("{}", render_enrollment(&enrollment));
        Ok(())
    }
}

pub fn run_spark_rotate(
    ctx: &CliContext,
    client: &str,
    token_file: Option<&PathBuf>,
) -> Result<()> {
    let by = ctx.require_by()?;
    let (enrollment, token) = Enrollments::open(&ctx.state)?.rotate_credential(client, by)?;
    if ctx.json {
        match token_file {
            Some(path) => {
                std::fs::write(path, &token)
                    .with_context(|| format!("write credential to {}", path.display()))?;
                eprintln!("credential written to {} (not printed)", path.display());
                return print_pretty_json(&serde_json::json!({
                    "enrollment": enrollment,
                    "token_file": path,
                }));
            }
            None => {
                return print_pretty_json(&serde_json::json!({
                    "enrollment": enrollment,
                    "token": token,
                }));
            }
        }
    }
    println!("{}", render_enrollment(&enrollment));
    emit_credential(&token, token_file)
}

pub fn run_spark_permissions(ctx: &CliContext, client: &str) -> Result<()> {
    let enrollments = Enrollments::open(&ctx.state)?;
    let enrollment = enrollments.get(client)?;
    let grants = Grants::open(&ctx.state)?;
    let grants = enrollment::grants_for(&grants, client)?;
    if ctx.json {
        print_pretty_json(&serde_json::json!({"enrollment": enrollment, "grants": grants}))
    } else {
        println!("{}", render_enrollment(&enrollment));
        if grants.is_empty() {
            println!("associated grants: (none)");
        } else {
            println!("associated grants:");
            for grant in &grants {
                println!("{}", render_grant(grant));
            }
        }
        Ok(())
    }
}

pub fn run_capabilities() -> Result<()> {
    print_pretty_json(&serde_json::json!({
        "orchestrator": {
            "backend": "local-changes-v1",
            "supervised": true,
            "scoped_file_replacements": true,
            "independent_verifier": true,
            "bounded_repair": true,
            "automatic_integration": false,
            "process_sandbox": false,
            "parallel_scheduler": false
        },
        "execution_engines": [CodexEngine.capabilities()],
        "inference_providers": {
            "contract_version": 1,
            "adapters": ["ollama", "openai_local"],
            "scope": "bounded text generation and application-owned pure checked_add; no coding assistant",
            "adapter_support": {
                "streaming": true,
                "serial_tools": true,
                "media": false,
                "structured_output": false,
                "parallel_tools": false,
                "exact_token_counting": false,
                "runtime_load_unload": false,
                "server_abort_confirmation": false
            },
            "target_capabilities": "configured/advertised and separately tested registry provenance; not inferred from adapter support"
        }
    }))
}

pub fn run_inference_create(
    ctx: &CliContext,
    config: &Path,
    request: &Path,
    target: Option<&str>,
    registry: Option<&PathBuf>,
) -> Result<()> {
    let config = Config::load(config)?;
    let registry = registry.map(|p| Registry::import(p, &config)).transpose()?;
    let request: Request = read_json(request)?;
    print_pretty_json(&JobStore::open(&ctx.state)?.create(
        config,
        registry,
        request,
        target.map(str::to_string),
    )?)
}

pub fn run_inference_run(
    ctx: &CliContext,
    job: &str,
    revision: u64,
    target: Option<&str>,
    one_turn: bool,
) -> Result<()> {
    GlobalStop::open(&ctx.state)?
        .state()?
        .ensure_admission_allowed()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(jobs::run(&ctx.state, job, revision, target, one_turn))?;
    print_pretty_json(&result)?;
    ensure!(
        matches!(result.status, JobStatus::Completed | JobStatus::Checkpoint),
        "direct job failed; inspect persisted generation/provenance; never automatically replay"
    );
    Ok(())
}

pub fn run_inference_show(ctx: &CliContext, job: &str, summary: bool) -> Result<()> {
    let job = JobStore::open(&ctx.state)?.job(job)?;
    if summary {
        print_pretty_json(&crate::telemetry::job_summary(&job))
    } else {
        print_pretty_json(&job)
    }
}

pub fn run_inference_events(ctx: &CliContext, job: &str) -> Result<()> {
    print_pretty_json(&JobStore::open(&ctx.state)?.events(job)?)
}

pub fn run_inference_cancel(ctx: &CliContext, job: &str, revision: u64) -> Result<()> {
    print_pretty_json(&JobStore::open(&ctx.state)?.cancel(job, revision)?)
}

pub fn run_inference_reconcile(ctx: &CliContext, job: &str, revision: u64) -> Result<()> {
    print_pretty_json(&JobStore::open(&ctx.state)?.reconcile(job, revision)?)
}

pub fn run_inference_registry_import(
    ctx: &CliContext,
    config: &Path,
    registry: &Path,
) -> Result<()> {
    let config = Config::load(config)?;
    let registry = Registry::import(registry, &config)?;
    std::fs::create_dir_all(&ctx.state)?;
    let path = ctx.state.join("inference-registry.json");
    let tmp = path.with_extension("writing");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&registry)?)?;
    std::fs::rename(tmp, &path)?;
    print_pretty_json(&serde_json::json!({
        "schema_version": registry.schema_version,
        "records": registry.records.len(),
        "path": path,
        "measurement_authority": "imported assertions; validation is not a benchmark run"
    }))
}

pub fn run_inference_resources(config: &Path) -> Result<()> {
    print_pretty_json(&Coordinator::open(&Config::load(config)?.admission_db)?.reservations()?)
}

pub fn run_inference_release_resource(
    ctx: &CliContext,
    config: &Path,
    resource: &str,
    reason: &str,
) -> Result<()> {
    let by = ctx.require_by()?;
    Coordinator::open(&Config::load(config)?.admission_db)?.acknowledge(resource, by, reason)?;
    print_pretty_json(&serde_json::json!({
        "resource": resource,
        "released_by_explicit_acknowledgement": true,
        "server_abort_confirmed": false
    }))
}

pub fn run_agent_create(
    ctx: &CliContext,
    spec: &Path,
    cursor_node: &Path,
    cursor_index_js: &Path,
) -> Result<()> {
    let spec: AgentSpec = read_json(spec)?;
    let cursor = CursorAgentPolicy::inspect(cursor_node, cursor_index_js, spec.model.clone())?;
    let mut agents = Agents::open(&ctx.state)?;
    let task = agents.create(spec, AgentBackend::CursorAgent(cursor))?;
    let digest = task.assignment.digest()?;
    if ctx.json {
        print_pretty_json(&serde_json::json!({"task": task, "assignment_digest": digest}))?;
    } else {
        println!("agent task {}  revision {}", task.id, task.revision);
        println!("assignment_digest: {digest}");
    }
    Ok(())
}

pub fn run_agent_create_codex(
    ctx: &CliContext,
    spec: &Path,
    codex_executable: &Path,
    codex_home: &Path,
) -> Result<()> {
    let spec: AgentSpec = read_json(spec)?;
    let verifier = PinnedCommand {
        executable: Executable::new(&spec.verify_executable)?,
        args: spec.verify_args.clone(),
    };
    let codex = CodexPolicy::inspect(codex_executable, codex_home, spec.model.clone(), verifier)?;
    let mut agents = Agents::open(&ctx.state)?;
    let task = agents.create(spec, AgentBackend::Codex(codex))?;
    let digest = task.assignment.digest()?;
    if ctx.json {
        print_pretty_json(&serde_json::json!({"task": task, "assignment_digest": digest}))?;
    } else {
        println!("agent task {}  revision {}", task.id, task.revision);
        println!("assignment_digest: {digest}");
    }
    Ok(())
}

pub fn run_agent_create_agy(ctx: &CliContext, spec: &Path, agy_executable: &Path) -> Result<()> {
    let spec: AgentSpec = read_json(spec)?;
    let agy = AgyAgentPolicy::inspect(agy_executable, spec.model.clone())?;
    let mut agents = Agents::open(&ctx.state)?;
    let task = agents.create(spec, AgentBackend::Agy(agy))?;
    let digest = task.assignment.digest()?;
    if ctx.json {
        print_pretty_json(&serde_json::json!({"task": task, "assignment_digest": digest}))?;
    } else {
        println!("agent task {}  revision {}", task.id, task.revision);
        println!("assignment_digest: {digest}");
    }
    Ok(())
}

pub fn run_agent_create_grok(ctx: &CliContext, spec: &Path, grok_executable: &Path) -> Result<()> {
    let spec: AgentSpec = read_json(spec)?;
    let grok = GrokAgentPolicy::inspect(grok_executable, spec.model.clone())?;
    let mut agents = Agents::open(&ctx.state)?;
    let task = agents.create(spec, AgentBackend::Grok(grok))?;
    let digest = task.assignment.digest()?;
    if ctx.json {
        print_pretty_json(&serde_json::json!({"task": task, "assignment_digest": digest}))?;
    } else {
        println!("agent task {}  revision {}", task.id, task.revision);
        println!("assignment_digest: {digest}");
    }
    Ok(())
}

pub fn run_agent_list(ctx: &CliContext) -> Result<()> {
    let tasks = Agents::open(&ctx.state)?.tasks()?;
    if ctx.json {
        print_pretty_json(&tasks)?;
    } else {
        for task in &tasks {
            println!("{}  {:?}", task.id, task.status);
        }
    }
    Ok(())
}

pub fn run_agent_show(ctx: &CliContext, task: &str) -> Result<()> {
    let task = Agents::open(&ctx.state)?.task(task)?;
    if ctx.json {
        print_pretty_json(&task)
    } else {
        println!("{task:#?}");
        Ok(())
    }
}

pub fn run_agent_approve(ctx: &CliContext, task: &str, revision: u64, digest: &str) -> Result<()> {
    let by = ctx.require_by()?;
    let task = Agents::open(&ctx.state)?.approve(task, revision, digest, by)?;
    if ctx.json {
        print_pretty_json(&task)
    } else {
        println!("{task:#?}");
        Ok(())
    }
}

pub fn run_agent_run(ctx: &CliContext, task: &str, revision: u64) -> Result<()> {
    let task = Agents::open(&ctx.state)?.run(task, revision)?;
    if ctx.json {
        print_pretty_json(&task)
    } else {
        println!("{task:#?}");
        Ok(())
    }
}

pub fn run_agent_cancel(ctx: &CliContext, task: &str, revision: u64) -> Result<()> {
    let task = Agents::open(&ctx.state)?.cancel(task, revision)?;
    if ctx.json {
        print_pretty_json(&task)
    } else {
        println!("{task:#?}");
        Ok(())
    }
}

pub fn run_agent_review(
    ctx: &CliContext,
    task: &str,
    revision: u64,
    digest: &str,
    accept: bool,
) -> Result<()> {
    let by = ctx.require_by()?;
    let task = Agents::open(&ctx.state)?.review(task, revision, digest, by, accept)?;
    if ctx.json {
        print_pretty_json(&task)
    } else {
        println!("{task:#?}");
        Ok(())
    }
}

pub fn run_agent_reconcile(ctx: &CliContext, task: &str, revision: u64) -> Result<()> {
    let task = Agents::open(&ctx.state)?.reconcile(task, revision)?;
    if ctx.json {
        print_pretty_json(&task)
    } else {
        println!("{task:#?}");
        Ok(())
    }
}

pub fn run_board_depend(ctx: &CliContext, task: &str, on: &str) -> Result<()> {
    ctx.client()?.add_dependency(task, on)?;
    println!("recorded: {task} depends on {on}");
    Ok(())
}

pub fn run_board_leases(ctx: &CliContext) -> Result<()> {
    let leases = ctx.client()?.leases()?;
    if ctx.json {
        print_pretty_json(&leases)?;
    } else if leases.is_empty() {
        println!("no active leases");
    } else {
        for lease in &leases {
            println!(
                "{}  task={}  quarantined={}  owner={}",
                lease["resource"].as_str().unwrap_or("?"),
                lease["task_id"].as_str().unwrap_or("?"),
                lease["quarantined"].as_bool().unwrap_or(false),
                lease["owner"]
            );
        }
    }
    Ok(())
}

pub fn run_board_leases_ack(ctx: &CliContext, resource: &str, reason: &str) -> Result<()> {
    let by = ctx.require_by()?;
    ctx.client()?.acknowledge_lease(resource, by, reason)?;
    println!("acknowledged: {resource} released");
    Ok(())
}

pub fn run_board_delete(ctx: &CliContext, task: &str) -> Result<()> {
    let deleted_id = ctx.client()?.delete_task(task)?;
    if ctx.json {
        print_pretty_json(&serde_json::json!({"deleted_id": deleted_id}))
    } else {
        println!("deleted: {deleted_id}");
        Ok(())
    }
}

pub fn run_board_clear(ctx: &CliContext, scope: crate::service::ClearScope) -> Result<()> {
    let outcome = ctx.client()?.clear_tasks(scope)?;
    if ctx.json {
        print_pretty_json(&outcome)?;
    } else {
        println!(
            "cleared {} task(s) ({} skipped)",
            outcome.deleted_ids.len(),
            outcome.skipped.len()
        );
        for skipped in &outcome.skipped {
            println!("  skipped {}: {}", skipped.id, skipped.reason);
        }
    }
    Ok(())
}

pub fn run_board(ctx: &CliContext) -> Result<()> {
    let rows = ctx.client()?.board()?;
    ctx.printer.print_board(&rows)
}

pub fn run_board_show(
    ctx: &CliContext,
    task: &str,
    no_preview: bool,
    preview_bytes: usize,
) -> Result<()> {
    let preview = if no_preview {
        None
    } else {
        Some(preview_bytes)
    };
    let detail = ctx.client()?.detail(task, preview)?;
    ctx.printer.print_detail(&detail)
}

pub fn run_board_approve(ctx: &CliContext, task: &str, revision: u64, digest: &str) -> Result<()> {
    let by = ctx.require_by()?;
    let detail = ctx.client()?.approve(task, revision, digest, by)?;
    ctx.printer.print_detail(&detail)
}

pub fn run_board_run(ctx: &CliContext, task: &str, revision: u64) -> Result<()> {
    let outcome = ctx.client()?.run(task, revision)?;
    ctx.printer.print_detail(&outcome.detail)?;
    if !outcome.succeeded {
        return Err(ExitError::new(
            classify_run_exit_code(&outcome.detail),
            "attempt failed; inspect the recorded task and preserved workspace",
        )
        .into());
    }
    Ok(())
}

pub fn classify_run_exit_code(detail: &crate::board::Detail) -> ExitCode {
    let status = detail.status.as_str();
    if status == "cancelled" {
        return ExitCode::Cancelled;
    }
    if let Some(last) = detail.attempts.last() {
        if let Some(verif) = last.verification_outcome.as_deref() {
            return if matches!(verif, "pass" | "passed" | "ok" | "succeeded") {
                ExitCode::WorkerFailed
            } else {
                ExitCode::VerificationFailed
            };
        }
        if status == "failed"
            && last
                .outcome
                .as_deref()
                .is_some_and(|o| o.contains("verification") || o.contains("verify"))
        {
            return ExitCode::VerificationFailed;
        }
    }
    ExitCode::WorkerFailed
}

pub fn run_board_cancel(ctx: &CliContext, task: &str, revision: u64) -> Result<()> {
    let detail = ctx.client()?.cancel(task, revision, ctx.by.as_deref())?;
    ctx.printer.print_detail(&detail)
}

pub fn run_board_reconcile(ctx: &CliContext, task: &str, revision: u64) -> Result<()> {
    let detail = ctx.client()?.reconcile(task, revision)?;
    ctx.printer.print_detail(&detail)
}

pub fn run_board_review(
    ctx: &CliContext,
    task: &str,
    revision: u64,
    digest: &str,
    accept: bool,
    comments: Vec<ReviewComment>,
) -> Result<()> {
    let by = ctx.require_by()?;
    let detail = ctx
        .client()?
        .review_with_comments(task, revision, digest, by, accept, comments)?;
    ctx.printer.print_detail(&detail)
}

#[allow(clippy::too_many_arguments)]
pub fn run_board_retry(
    ctx: &CliContext,
    task: &str,
    revision: u64,
    reset: bool,
    from_step: Option<usize>,
    extra_steps: Option<usize>,
    guidance: Option<String>,
    run: bool,
) -> Result<()> {
    let by = ctx.require_by()?;
    let client = ctx.client()?;
    let retried = client.retry(task, revision, by, reset, from_step, extra_steps, guidance)?;
    if run {
        let outcome = client.run(&retried.id, retried.revision)?;
        ctx.printer.print_detail(&outcome.detail)?;
        if !outcome.succeeded {
            return Err(ExitError::new(
                classify_run_exit_code(&outcome.detail),
                "attempt failed; inspect the recorded task and preserved workspace",
            )
            .into());
        }
    } else {
        ctx.printer.print_detail(&retried)?;
    }
    Ok(())
}

pub fn run_global_stop(ctx: &CliContext, reason: &str) -> Result<()> {
    let by = ctx.require_by()?;
    let outcome = ctx.client()?.stop_all(by, reason)?;
    if ctx.json {
        return print_pretty_json(&outcome);
    }
    print!("{}", render_stop_state(&outcome.state));
    println!("cancelled: {}", outcome.cancelled.len());
    for id in &outcome.cancelled {
        println!("  - {id}");
    }
    if !outcome.not_cancelled.is_empty() {
        println!("not cancelled (already settled or refused):");
        for line in &outcome.not_cancelled {
            println!("  - {line}");
        }
    }
    Ok(())
}

pub fn run_global_stop_status(ctx: &CliContext) -> Result<()> {
    let state = ctx.client()?.stop_state()?;
    if ctx.json {
        print_pretty_json(&state)
    } else {
        print!("{}", render_stop_state(&state));
        Ok(())
    }
}

pub fn run_global_resume(ctx: &CliContext, reason: &str) -> Result<()> {
    let by = ctx.require_by()?;
    let state = ctx.client()?.resume(by, reason)?;
    if ctx.json {
        print_pretty_json(&state)
    } else {
        print!("{}", render_stop_state(&state));
        Ok(())
    }
}

pub enum OrchestrateAction<'a> {
    Prepare {
        spec: &'a Path,
        config: &'a Path,
    },
    List,
    Show {
        task: &'a str,
        summary: bool,
    },
    Events {
        task: &'a str,
    },
    Approve {
        task: &'a str,
        revision: u64,
        digest: &'a str,
    },
    Run {
        task: &'a str,
        revision: u64,
    },
    Cancel {
        task: &'a str,
        revision: u64,
    },
    Reconcile {
        task: &'a str,
        revision: u64,
    },
    Review {
        task: &'a str,
        revision: u64,
        digest: &'a str,
        accept: bool,
    },
}

pub fn run_orchestrate(ctx: &CliContext, action: OrchestrateAction<'_>) -> Result<()> {
    use crate::orchestration::{Orchestrator, Status as OrchStatus};
    let mut orchestrator = Orchestrator::open(&ctx.state)?;
    let is_run = matches!(action, OrchestrateAction::Run { .. });
    let task = match action {
        OrchestrateAction::Prepare { spec, config } => orchestrator.create(
            read_json(spec)?,
            Config::load(config)?,
            &std::env::current_exe()?,
        )?,
        OrchestrateAction::List => {
            let tasks = orchestrator
                .tasks()?
                .into_iter()
                .map(|t| {
                    serde_json::json!({
                        "id": t.id,
                        "revision": t.revision,
                        "status": t.status,
                        "objective": t.assignment.spec.objective,
                        "repository": t.assignment.repository.checkout,
                        "workspace": t.assignment.workspace,
                        "rounds": t.rounds.len()
                    })
                })
                .collect::<Vec<_>>();
            return print_pretty_json(&tasks);
        }
        OrchestrateAction::Show { task, summary } => {
            let task = orchestrator.task(task)?;
            if summary {
                return print_pretty_json(&orchestrator.summary(&task)?);
            }
            task
        }
        OrchestrateAction::Events { task } => {
            return print_pretty_json(&orchestrator.events(task)?);
        }
        OrchestrateAction::Approve {
            task,
            revision,
            digest,
        } => {
            let by = ctx.require_by()?;
            orchestrator.approve(task, revision, digest, by)?
        }
        OrchestrateAction::Run { task, revision } => {
            GlobalStop::open(&ctx.state)?
                .state()?
                .ensure_admission_allowed()?;
            let resource = orchestrator
                .task(task)?
                .assignment
                .repository
                .identity
                .clone();
            crate::service::with_repository_lease(&ctx.state, resource, task.to_string(), || {
                orchestrator.run(task, revision)
            })?
        }
        OrchestrateAction::Cancel { task, revision } => orchestrator.cancel(task, revision)?,
        OrchestrateAction::Reconcile { task, revision } => {
            orchestrator.reconcile(task, revision)?
        }
        OrchestrateAction::Review {
            task,
            revision,
            digest,
            accept,
        } => {
            let by = ctx.require_by()?;
            orchestrator.review(task, revision, digest, by, accept)?
        }
    };
    print_pretty_json(&serde_json::json!({
        "assignment_digest": task.assignment.digest()?,
        "evidence_digest": orchestrator.evidence_digest(&task)?,
        "task": task,
        "process_sandbox": false
    }))?;
    if is_run {
        ensure!(
            task.status == OrchStatus::AwaitingReview,
            "orchestration did not pass independent verification; inspect retained task/evidence"
        );
    }
    Ok(())
}

pub enum StoreAction<'a> {
    Register {
        path: &'a Path,
    },
    Context {
        repository: &'a str,
        objective: &'a str,
        budget: usize,
    },
    Create {
        repository: &'a str,
        objective: &'a str,
        acceptance: &'a str,
        contents: &'a str,
        budget: usize,
        timeout_ms: u64,
        verification_timeout_ms: u64,
        log_bytes: usize,
    },
    List,
    CreateCodex {
        repository: &'a str,
        objective: &'a str,
        acceptance: &'a str,
        contents: &'a str,
        output_file: &'a str,
        codex_executable: &'a Path,
        codex_home: &'a Path,
        model: &'a str,
        verify_executable: &'a Path,
        verify_arg: &'a [String],
        budget: usize,
        timeout_ms: u64,
        verification_timeout_ms: u64,
        log_bytes: usize,
    },
    Show {
        task: &'a str,
        summary: bool,
    },
    Events {
        task: &'a str,
    },
    Revise {
        task: &'a str,
        revision: u64,
        contents: &'a str,
        outcome: FakeOutcome,
    },
    Approve {
        task: &'a str,
        revision: u64,
        digest: &'a str,
    },
    Run {
        task: &'a str,
        revision: u64,
    },
    Reconcile {
        task: &'a str,
        revision: u64,
    },
    Cancel {
        task: &'a str,
        revision: u64,
    },
    Review {
        task: &'a str,
        revision: u64,
        digest: &'a str,
        accept: bool,
    },
}

pub fn run_store(ctx: &CliContext, action: StoreAction<'_>) -> Result<()> {
    let is_run = matches!(action, StoreAction::Run { .. });
    let mut store = Store::open(&ctx.state)?;
    let task = match action {
        StoreAction::Register { path } => {
            let (id, repository) = store.register(path)?;
            return print_pretty_json(&serde_json::json!({"id": id, "repository": repository}));
        }
        StoreAction::Context {
            repository,
            objective,
            budget,
        } => {
            let repo = store.repository(repository)?;
            return print_pretty_json(&prepare(&repo, objective, budget)?);
        }
        StoreAction::Create {
            repository,
            objective,
            acceptance,
            contents,
            budget,
            timeout_ms,
            verification_timeout_ms,
            log_bytes,
        } => {
            let mut policy = ExecutionPolicy::new(&std::env::current_exe()?)?;
            policy.timeout_ms = timeout_ms;
            policy.verification_timeout_ms = verification_timeout_ms;
            policy.log_bytes = log_bytes;
            store.create(
                repository,
                objective.to_string(),
                acceptance.to_string(),
                contents.to_string(),
                budget,
                policy,
            )?
        }
        StoreAction::List => return print_pretty_json(&store.tasks()?),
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
            budget,
            timeout_ms,
            verification_timeout_ms,
            log_bytes,
        } => {
            let provider = CodexPolicy::inspect(
                codex_executable,
                codex_home,
                model.to_string(),
                PinnedCommand {
                    executable: Executable::new(verify_executable)?,
                    args: verify_arg.to_vec(),
                },
            )?;
            let mut execution = ExecutionPolicy::new(&std::env::current_exe()?)?;
            execution.timeout_ms = timeout_ms;
            execution.verification_timeout_ms = verification_timeout_ms;
            execution.log_bytes = log_bytes;
            store.create_codex(CodexRequest {
                repository_id: repository.to_string(),
                objective: objective.to_string(),
                acceptance: acceptance.to_string(),
                contents: contents.to_string(),
                output_file: output_file.to_string(),
                budget,
                execution,
                policy: provider,
            })?
        }
        StoreAction::Show { task, summary } => {
            let task = store.task(task)?;
            if summary {
                return print_pretty_json(&crate::telemetry::engine_summary(&task));
            }
            task
        }
        StoreAction::Events { task } => return print_pretty_json(&store.events(task)?),
        StoreAction::Revise {
            task,
            revision,
            contents,
            outcome,
        } => store.revise(task, revision, contents.to_string(), outcome)?,
        StoreAction::Approve {
            task,
            revision,
            digest,
        } => {
            let by = ctx.require_by()?;
            store.approve(task, revision, digest, by)?
        }
        StoreAction::Run { task, revision } => {
            GlobalStop::open(&ctx.state)?
                .state()?
                .ensure_admission_allowed()?;
            let resource = store.task(task)?.assignment.repository.identity.clone();
            crate::service::with_repository_lease(&ctx.state, resource, task.to_string(), || {
                if store.task(task)?.assignment.backend == "codex-exec-v1" {
                    CodexEngine.execute(&mut store, task, revision)
                } else {
                    store.run(task, revision)
                }
            })?
        }
        StoreAction::Reconcile { task, revision } => store.reconcile(task, revision)?,
        StoreAction::Cancel { task, revision } => {
            let by = ctx.require_by()?;
            store.cancel(task, revision, by)?
        }
        StoreAction::Review {
            task,
            revision,
            digest,
            accept,
        } => {
            let by = ctx.require_by()?;
            store.review(task, revision, digest, by, accept)?
        }
    };
    print_task(&store, &task)?;
    ensure!(
        !(is_run
            && matches!(
                task.status,
                Status::Failed | Status::Cancelled | Status::TimedOut | Status::Unknown
            )),
        "attempt failed; inspect the recorded task and preserved workspace"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{AttemptDetail, Detail};

    fn detail_with(status: &str, verif: Option<&str>, task_error: Option<&str>) -> Detail {
        Detail {
            kind: "agent".into(),
            id: "t1".into(),
            revision: 2,
            assignment_digest: "d".into(),
            status: status.into(),
            backend: "codex".into(),
            objective: "o".into(),
            repository: ".".into(),
            branch: None,
            workspace: ".".into(),
            agent: "codex".into(),
            allowed_scope: vec![],
            budget: vec![],
            approved_by: None,
            approved_at: None,
            attempts: vec![AttemptDetail {
                id: "a1".into(),
                started_at: Some(1),
                ended_at: Some(2),
                outcome: Some("needs_work".into()),
                execution_outcome: Some("needs_work".into()),
                verification_outcome: verif.map(str::to_string),
                error: None,
                previews: vec![],
            }],
            task_error: task_error.map(str::to_string),
            reviewer: None,
            accepted: None,
            reviewed_at: None,
            evidence_digest: None,
            depends_on: vec![],
            conflict: None,
            workspace_warning: None,
            progress: None,
            routing: vec![],
            workflow: None,
            integration: None,
            parent_workflow_id: None,
        }
    }

    #[test]
    fn classify_run_exit_code_never_treats_passing_verifier_as_exit_4() {
        let worker_incomplete = detail_with(
            "needs_work",
            Some("succeeded"),
            Some("independent verification succeeded; agentlet incomplete"),
        );
        assert_eq!(
            classify_run_exit_code(&worker_incomplete),
            ExitCode::WorkerFailed
        );

        let verif_failed = detail_with("needs_work", Some("failed"), None);
        assert_eq!(
            classify_run_exit_code(&verif_failed),
            ExitCode::VerificationFailed
        );

        let cancelled = detail_with("cancelled", None, None);
        assert_eq!(classify_run_exit_code(&cancelled), ExitCode::Cancelled);
    }
}
