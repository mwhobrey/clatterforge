//! CLI transport abstraction over local `TaskService` and HTTP `clatterforge serve` (ADR 0019).

use crate::{
    board::{Detail, Row},
    cli_config::CliConfig,
    integration::IntegrationTarget,
    service::{ClearOutcome, ClearScope, RunOutcome, StopAllOutcome, TaskService},
    stop::StopState,
    store::ReviewComment,
    workflow::{TimeoutOverrides, Workflows},
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitCode {
    Success = 0,
    GeneralError = 1,
    Usage = 2,
    WorkerFailed = 3,
    VerificationFailed = 4,
    PreconditionRefused = 5,
    AuthRefused = 6,
    Cancelled = 130,
}

#[derive(Debug)]
pub struct ExitError {
    pub code: ExitCode,
    pub message: String,
}

impl ExitError {
    pub fn new(code: ExitCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ExitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ExitError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportKind {
    Local,
    Http { base_url: String },
}

enum TransportBackend {
    Local,
    Http {
        base_url: String,
        token: Option<String>,
        client: reqwest::Client,
        runtime: tokio::runtime::Runtime,
    },
}

#[derive(Debug, Clone, Default)]
pub struct CreateWorkflowRequest {
    pub profile: String,
    pub objective: String,
    pub acceptance: String,
    pub allowed_files: Vec<String>,
    pub auto_scope: bool,
    pub generation_timeout_ms: Option<u64>,
    pub generation_idle_timeout_ms: Option<u64>,
    pub verification_timeout_ms: Option<u64>,
    pub require_clean_checkout: Option<bool>,
    pub human_review_checklist: Vec<crate::task_graph::HumanChecklistItem>,
}

pub struct ForgeClient {
    state_dir: PathBuf,
    backend: TransportBackend,
}

impl ForgeClient {
    pub fn local_only(state_dir: PathBuf) -> Self {
        Self {
            state_dir,
            backend: TransportBackend::Local,
        }
    }

    /// Connect using ADR 0019 hybrid transport precedence:
    /// 1. `--local` -> direct local `TaskService`.
    /// 2. `--url`, `--remote`, or `cli.toml` `default_remote` -> HTTP only (fail closed).
    /// 3. Default -> probe local `http://127.0.0.1:<local_port>/health` (verifying `state_id`) +
    ///    `<state>/serve-token`; use HTTP if healthy and matching, else fall back locally.
    pub fn connect(
        state_dir: &Path,
        config: &CliConfig,
        explicit_url: Option<&str>,
        explicit_remote: Option<&str>,
        force_local: bool,
    ) -> Result<Self> {
        Self::connect_with_timeout(
            state_dir,
            config,
            explicit_url,
            explicit_remote,
            force_local,
            Duration::from_secs(600),
        )
    }

    pub fn connect_with_timeout(
        state_dir: &Path,
        config: &CliConfig,
        explicit_url: Option<&str>,
        explicit_remote: Option<&str>,
        force_local: bool,
        timeout: Duration,
    ) -> Result<Self> {
        if force_local {
            return Ok(Self::local_only(state_dir.to_path_buf()));
        }

        if let Some(url) = explicit_url {
            let base = normalize_base_url(url);
            let token = read_token_for_url(state_dir, &base);
            return Self::new_http(state_dir.to_path_buf(), base, token, timeout);
        }

        if let Some(profile_name) = explicit_remote.or(config.default_remote.as_deref()) {
            let profile = config
                .remotes
                .get(profile_name)
                .with_context(|| format!("unknown remote profile '{profile_name}' in cli.toml"))?;
            let token = match profile.resolve_token()? {
                Some(tok) => Some(tok),
                None => env_token(),
            };
            let base = normalize_base_url(&profile.url);
            return Self::new_http(state_dir.to_path_buf(), base, token, timeout);
        }

        let port = config.local_port.unwrap_or(8787);
        let base = format!("http://127.0.0.1:{port}");
        if let Some(token) = read_serve_token(state_dir) {
            let expected_state = crate::serve::state_fingerprint(state_dir);
            let client = build_http_client(timeout, true)?;
            let runtime = build_runtime()?;
            let healthy = runtime.block_on(async {
                let Ok(resp) = client
                    .get(format!("{base}/health"))
                    .timeout(Duration::from_millis(1500))
                    .send()
                    .await
                else {
                    return false;
                };
                if !resp.status().is_success() {
                    return false;
                }
                let Ok(val) = resp.json::<serde_json::Value>().await else {
                    return false;
                };
                val.get("status").and_then(|s| s.as_str()) == Some("ok")
                    && val.get("state_id").and_then(|s| s.as_str()) == Some(expected_state.as_str())
            });
            if healthy {
                return Ok(Self {
                    state_dir: state_dir.to_path_buf(),
                    backend: TransportBackend::Http {
                        base_url: base,
                        token: Some(token),
                        client,
                        runtime,
                    },
                });
            }
        }

        Ok(Self::local_only(state_dir.to_path_buf()))
    }

    fn new_http(
        state_dir: PathBuf,
        base_url: String,
        token: Option<String>,
        timeout: Duration,
    ) -> Result<Self> {
        let client = build_http_client(timeout, is_loopback_url(&base_url))?;
        let runtime = build_runtime()?;
        Ok(Self {
            state_dir,
            backend: TransportBackend::Http {
                base_url,
                token,
                client,
                runtime,
            },
        })
    }

    pub fn kind(&self) -> TransportKind {
        match &self.backend {
            TransportBackend::Local => TransportKind::Local,
            TransportBackend::Http { base_url, .. } => TransportKind::Http {
                base_url: base_url.clone(),
            },
        }
    }

    pub fn is_http(&self) -> bool {
        matches!(self.backend, TransportBackend::Http { .. })
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn health(&self) -> Result<bool> {
        match &self.backend {
            TransportBackend::Local => Ok(false),
            TransportBackend::Http {
                base_url,
                client,
                runtime,
                ..
            } => {
                let url = format!("{base_url}/health");
                let ok = runtime.block_on(async {
                    match client
                        .get(&url)
                        .timeout(Duration::from_secs(3))
                        .send()
                        .await
                    {
                        Ok(resp) => resp.status().is_success(),
                        Err(_) => false,
                    }
                });
                Ok(ok)
            }
        }
    }

    pub fn board(&self) -> Result<Vec<Row>> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .board()
                .map_err(map_local_error),
            TransportBackend::Http { .. } => self.http_get("/api/tasks"),
        }
    }

    pub fn detail(&self, id: &str, preview_bytes: Option<usize>) -> Result<Detail> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .detail(id, preview_bytes)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                let encoded = encode_path_segment(id);
                let path = match preview_bytes {
                    None => format!("/api/tasks/{encoded}?no_preview=true"),
                    Some(n) => format!("/api/tasks/{encoded}?preview_bytes={n}"),
                };
                self.http_get(&path)
            }
        }
    }

    pub fn create_workflow(&self, req: &CreateWorkflowRequest) -> Result<Detail> {
        match &self.backend {
            TransportBackend::Local => {
                let mut workflows = Workflows::open(&self.state_dir)?;
                let scope = if !req.allowed_files.is_empty() {
                    Some(req.allowed_files.clone())
                } else if req.auto_scope {
                    let prof = workflows.profile(&req.profile)?;
                    let suggestion = crate::repo_index::suggest_files_for_objective(
                        &self.state_dir,
                        &prof,
                        &req.objective,
                        &req.acceptance,
                        16,
                    )?;
                    if suggestion.matched.is_empty() || suggestion.merged_scope.is_empty() {
                        None
                    } else {
                        Some(suggestion.merged_scope)
                    }
                } else {
                    None
                };
                let w = workflows.create_with_options(
                    &req.profile,
                    req.objective.clone(),
                    req.acceptance.clone(),
                    scope,
                    TimeoutOverrides {
                        generation_timeout_ms: req.generation_timeout_ms,
                        generation_idle_timeout_ms: req.generation_idle_timeout_ms,
                        verification_timeout_ms: req.verification_timeout_ms,
                        soft_timeouts: None,
                        require_clean_checkout: req.require_clean_checkout,
                    },
                    req.human_review_checklist.clone(),
                )?;
                TaskService::open(&self.state_dir)?
                    .detail(&w.id, None)
                    .map_err(map_local_error)
            }
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body<'a> {
                    profile: &'a str,
                    objective: &'a str,
                    acceptance: &'a str,
                    allowed_files: &'a [String],
                    auto_scope: bool,
                    generation_timeout_ms: Option<u64>,
                    generation_idle_timeout_ms: Option<u64>,
                    verification_timeout_ms: Option<u64>,
                    require_clean_checkout: Option<bool>,
                    #[serde(skip_serializing_if = "<[_]>::is_empty")]
                    human_review_checklist: &'a [crate::task_graph::HumanChecklistItem],
                }
                self.http_post(
                    "/api/workflows",
                    &Body {
                        profile: &req.profile,
                        objective: &req.objective,
                        acceptance: &req.acceptance,
                        allowed_files: &req.allowed_files,
                        auto_scope: req.auto_scope,
                        generation_timeout_ms: req.generation_timeout_ms,
                        generation_idle_timeout_ms: req.generation_idle_timeout_ms,
                        verification_timeout_ms: req.verification_timeout_ms,
                        require_clean_checkout: req.require_clean_checkout,
                        human_review_checklist: &req.human_review_checklist,
                    },
                )
            }
        }
    }

    pub fn approve(&self, id: &str, revision: u64, digest: &str, by: &str) -> Result<Detail> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .approve(id, revision, digest, by)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body<'a> {
                    revision: u64,
                    digest: &'a str,
                    by: &'a str,
                }
                let encoded = encode_path_segment(id);
                self.http_post(
                    &format!("/api/tasks/{encoded}/approve"),
                    &Body {
                        revision,
                        digest,
                        by,
                    },
                )
            }
        }
    }

    pub fn run(&self, id: &str, revision: u64) -> Result<RunOutcome> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .run(id, revision)
                .map_err(map_local_error),
            TransportBackend::Http {
                base_url,
                token,
                client,
                runtime,
            } => {
                #[derive(Serialize)]
                struct Body {
                    revision: u64,
                }
                let encoded = encode_path_segment(id);
                let url = format!("{base_url}/api/tasks/{encoded}/run");
                runtime.block_on(async {
                    let mut req = client.post(&url).json(&Body { revision });
                    if let Some(tok) = token {
                        req = req.bearer_auth(tok);
                    }
                    let resp = req
                        .send()
                        .await
                        .with_context(|| format!("request POST {url} failed"))?;
                    let header_succeeded = resp
                        .headers()
                        .get("x-clatterforge-run-succeeded")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| match v {
                            "true" => Some(true),
                            "false" => Some(false),
                            _ => None,
                        });
                    let detail: Detail = decode_http_response(resp).await?;
                    let succeeded =
                        header_succeeded.unwrap_or_else(|| detail_run_succeeded(&detail));
                    Ok(RunOutcome { detail, succeeded })
                })
            }
        }
    }

    pub fn cancel(&self, id: &str, revision: u64, by: Option<&str>) -> Result<Detail> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .cancel(id, revision, by)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body<'a> {
                    revision: u64,
                    by: Option<&'a str>,
                }
                let encoded = encode_path_segment(id);
                self.http_post(
                    &format!("/api/tasks/{encoded}/cancel"),
                    &Body { revision, by },
                )
            }
        }
    }

    pub fn reconcile(&self, id: &str, revision: u64) -> Result<Detail> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .reconcile(id, revision)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body {
                    revision: u64,
                }
                let encoded = encode_path_segment(id);
                self.http_post(
                    &format!("/api/tasks/{encoded}/reconcile"),
                    &Body { revision },
                )
            }
        }
    }

    pub fn review_with_comments(
        &self,
        id: &str,
        revision: u64,
        digest: &str,
        by: &str,
        accept: bool,
        comments: Vec<ReviewComment>,
    ) -> Result<Detail> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .review_with_comments(id, revision, digest, by, accept, comments)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body<'a> {
                    revision: u64,
                    digest: &'a str,
                    by: &'a str,
                    accept: bool,
                    comments: Vec<ReviewComment>,
                }
                let encoded = encode_path_segment(id);
                self.http_post(
                    &format!("/api/tasks/{encoded}/review"),
                    &Body {
                        revision,
                        digest,
                        by,
                        accept,
                        comments,
                    },
                )
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn retry(
        &self,
        id: &str,
        revision: u64,
        by: &str,
        reset_workspace: bool,
        from_step: Option<usize>,
        extra_steps: Option<usize>,
        guidance: Option<String>,
    ) -> Result<Detail> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .retry(
                    id,
                    revision,
                    by,
                    reset_workspace,
                    from_step,
                    extra_steps,
                    guidance,
                )
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body<'a> {
                    revision: u64,
                    by: &'a str,
                    reset_workspace: bool,
                    from_step: Option<usize>,
                    extra_steps: Option<usize>,
                    guidance: Option<String>,
                }
                let encoded = encode_path_segment(id);
                self.http_post(
                    &format!("/api/tasks/{encoded}/retry"),
                    &Body {
                        revision,
                        by,
                        reset_workspace,
                        from_step,
                        extra_steps,
                        guidance,
                    },
                )
            }
        }
    }

    pub fn prepare_integration(
        &self,
        id: &str,
        by: &str,
        target: IntegrationTarget,
    ) -> Result<Detail> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .prepare_integration_with_target(id, by, target)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body<'a> {
                    by: &'a str,
                    target: IntegrationTarget,
                }
                let encoded = encode_path_segment(id);
                self.http_post(
                    &format!("/api/tasks/{encoded}/integration/prepare"),
                    &Body { by, target },
                )
            }
        }
    }

    pub fn integrate(
        &self,
        id: &str,
        revision: u64,
        digest: &str,
        by: &str,
        rollback: bool,
    ) -> Result<Detail> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .integrate(id, revision, digest, by, rollback)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body<'a> {
                    revision: u64,
                    digest: &'a str,
                    by: &'a str,
                    rollback: bool,
                }
                let encoded = encode_path_segment(id);
                self.http_post(
                    &format!("/api/tasks/{encoded}/integration"),
                    &Body {
                        revision,
                        digest,
                        by,
                        rollback,
                    },
                )
            }
        }
    }

    pub fn add_dependency(&self, id: &str, on: &str) -> Result<()> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .add_dependency(id, on)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body<'a> {
                    on: &'a str,
                }
                let encoded = encode_path_segment(id);
                self.http_post_no_content(&format!("/api/tasks/{encoded}/depend"), &Body { on })
            }
        }
    }

    pub fn leases(&self) -> Result<Vec<serde_json::Value>> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .leases()
                .map_err(map_local_error),
            TransportBackend::Http { .. } => self.http_get("/api/leases"),
        }
    }

    pub fn acknowledge_lease(&self, resource: &str, by: &str, reason: &str) -> Result<()> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .acknowledge_lease(resource, by, reason)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body<'a> {
                    resource: &'a str,
                    by: &'a str,
                    reason: &'a str,
                }
                self.http_post_no_content(
                    "/api/leases/acknowledge",
                    &Body {
                        resource,
                        by,
                        reason,
                    },
                )
            }
        }
    }

    pub fn delete_task(&self, id: &str) -> Result<String> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .delete_task(id)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Deserialize)]
                struct Resp {
                    deleted_id: String,
                }
                let encoded = encode_path_segment(id);
                let resp: Resp = self.http_delete(&format!("/api/tasks/{encoded}"))?;
                Ok(resp.deleted_id)
            }
        }
    }

    pub fn clear_tasks(&self, scope: ClearScope) -> Result<ClearOutcome> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .clear_tasks(scope)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body {
                    scope: ClearScope,
                }
                self.http_post("/api/tasks/clear", &Body { scope })
            }
        }
    }

    pub fn stop_state(&self) -> Result<StopState> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .stop_state()
                .map_err(map_local_error),
            TransportBackend::Http { .. } => self.http_get("/api/stop"),
        }
    }

    pub fn stop_all(&self, by: &str, reason: &str) -> Result<StopAllOutcome> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .stop_all(by, reason)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body<'a> {
                    by: &'a str,
                    reason: &'a str,
                }
                self.http_post("/api/stop", &Body { by, reason })
            }
        }
    }

    pub fn resume(&self, by: &str, reason: &str) -> Result<StopState> {
        match &self.backend {
            TransportBackend::Local => TaskService::open(&self.state_dir)?
                .resume(by, reason)
                .map_err(map_local_error),
            TransportBackend::Http { .. } => {
                #[derive(Serialize)]
                struct Body<'a> {
                    by: &'a str,
                    reason: &'a str,
                }
                self.http_post("/api/stop/resume", &Body { by, reason })
            }
        }
    }

    pub fn profiles(&self) -> Result<Vec<serde_json::Value>> {
        match &self.backend {
            TransportBackend::Local => {
                let profiles = Workflows::open(&self.state_dir)?.profiles()?;
                profiles
                    .into_iter()
                    .map(|p| serde_json::to_value(p).map_err(anyhow::Error::from))
                    .collect()
            }
            TransportBackend::Http { .. } => self.http_get("/api/workflow-profiles"),
        }
    }

    pub fn presets(&self) -> Result<Vec<serde_json::Value>> {
        match &self.backend {
            TransportBackend::Local => {
                let presets = crate::agent_preset::AgentPresets::open(&self.state_dir)?.list()?;
                presets
                    .into_iter()
                    .map(|p| serde_json::to_value(p).map_err(anyhow::Error::from))
                    .collect()
            }
            TransportBackend::Http { .. } => self.http_get("/api/agent-presets"),
        }
    }

    fn http_get<R: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<R> {
        let TransportBackend::Http {
            base_url,
            token,
            client,
            runtime,
        } = &self.backend
        else {
            unreachable!();
        };
        let url = format!("{base_url}{path}");
        runtime.block_on(async {
            let mut req = client.get(&url);
            if let Some(tok) = token {
                req = req.bearer_auth(tok);
            }
            let resp = req
                .send()
                .await
                .with_context(|| format!("request GET {url} failed"))?;
            decode_http_response(resp).await
        })
    }

    fn http_post<B: Serialize, R: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<R> {
        let TransportBackend::Http {
            base_url,
            token,
            client,
            runtime,
        } = &self.backend
        else {
            unreachable!();
        };
        let url = format!("{base_url}{path}");
        runtime.block_on(async {
            let mut req = client.post(&url).json(body);
            if let Some(tok) = token {
                req = req.bearer_auth(tok);
            }
            let resp = req
                .send()
                .await
                .with_context(|| format!("request POST {url} failed"))?;
            decode_http_response(resp).await
        })
    }

    fn http_post_no_content<B: Serialize>(&self, path: &str, body: &B) -> Result<()> {
        let TransportBackend::Http {
            base_url,
            token,
            client,
            runtime,
        } = &self.backend
        else {
            unreachable!();
        };
        let url = format!("{base_url}{path}");
        runtime.block_on(async {
            let mut req = client.post(&url).json(body);
            if let Some(tok) = token {
                req = req.bearer_auth(tok);
            }
            let resp = req
                .send()
                .await
                .with_context(|| format!("request POST {url} failed"))?;
            ensure_http_success(resp).await
        })
    }

    fn http_delete<R: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<R> {
        let TransportBackend::Http {
            base_url,
            token,
            client,
            runtime,
        } = &self.backend
        else {
            unreachable!();
        };
        let url = format!("{base_url}{path}");
        runtime.block_on(async {
            let mut req = client.delete(&url);
            if let Some(tok) = token {
                req = req.bearer_auth(tok);
            }
            let resp = req
                .send()
                .await
                .with_context(|| format!("request DELETE {url} failed"))?;
            decode_http_response(resp).await
        })
    }
}

fn detail_run_succeeded(detail: &Detail) -> bool {
    match detail.kind.as_str() {
        "workflow" | "agent" | "orchestration" => detail.status == "awaiting_review",
        _ => !matches!(
            detail.status.as_str(),
            "failed" | "cancelled" | "timed_out" | "unknown"
        ),
    }
}

fn normalize_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_string()
}

fn env_token() -> Option<String> {
    std::env::var("CLATTERFORGE_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn read_serve_token(state_dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(state_dir.join("serve-token")).ok()?;
    let trimmed = raw.trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn is_loopback_url(base: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base) else {
        return false;
    };
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    )
}

fn read_token_for_url(state_dir: &Path, base: &str) -> Option<String> {
    env_token().or_else(|| {
        if is_loopback_url(base) {
            read_serve_token(state_dir)
        } else {
            None
        }
    })
}

fn build_http_client(timeout: Duration, no_proxy: bool) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .timeout(timeout);
    if no_proxy {
        builder = builder.no_proxy();
    }
    builder.build().context("build HTTP client")
}

fn build_runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("build tokio runtime")
}

async fn ensure_http_success(resp: reqwest::Response) -> Result<()> {
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    let text = resp.text().await.unwrap_or_default();
    let msg = if text.trim().is_empty() {
        format!("server returned HTTP {}", status.as_u16())
    } else {
        text.trim().to_owned()
    };
    Err(map_http_error(status.as_u16(), msg))
}

async fn decode_http_response<R: for<'de> Deserialize<'de>>(resp: reqwest::Response) -> Result<R> {
    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        let msg = if text.trim().is_empty() {
            format!("server returned HTTP {}", status.as_u16())
        } else {
            text.trim().to_owned()
        };
        return Err(map_http_error(status.as_u16(), msg));
    }
    resp.json::<R>()
        .await
        .context("decode server JSON response")
}

fn map_http_error(status: u16, msg: String) -> anyhow::Error {
    match status {
        401 | 403 => ExitError::new(ExitCode::AuthRefused, msg).into(),
        409 => ExitError::new(ExitCode::PreconditionRefused, msg).into(),
        400 | 404 | 412 | 422 if is_precondition_message(&msg) => {
            ExitError::new(ExitCode::PreconditionRefused, msg).into()
        }
        _ => anyhow::anyhow!("{msg}"),
    }
}

pub fn map_local_error(err: anyhow::Error) -> anyhow::Error {
    if err.downcast_ref::<ExitError>().is_some() {
        return err;
    }
    let msg = format!("{err:#}");
    if is_precondition_message(&msg) {
        return ExitError::new(ExitCode::PreconditionRefused, msg).into();
    }
    err
}

pub fn is_precondition_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("revision conflict")
        || lower.contains("digest mismatch")
        || lower.contains("does not match")
        || lower.contains("approval digest")
        || lower.contains("evidence digest")
        || lower.contains("plan digest")
        || lower.contains("global stop is engaged")
        || lower.contains("repository lease")
        || lower.contains("busy")
        || lower.contains("depends on")
        || lower.contains("dependency")
        || lower.contains("drift")
        || lower.contains("base moved from")
        || lower.contains("repository changed since")
        || lower.contains("cannot approve")
        || lower.contains("cannot review")
        || lower.contains("cannot cancel")
        || lower.contains("cannot integrate")
        || lower.contains("cannot reconcile")
        || lower.contains("cannot retry")
        || lower.contains("must be accepted before")
}

fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn ensure_local_only_allowed(
    explicit_url: Option<&str>,
    explicit_remote: Option<&str>,
    command_name: &str,
) -> Result<()> {
    if explicit_url.is_some() || explicit_remote.is_some() {
        bail!(
            "`{command_name}` operates on local state only and cannot be used with --url or --remote"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_check_uses_parsed_host_and_rejects_userinfo_bypass() {
        assert!(is_loopback_url("http://127.0.0.1:8787"));
        assert!(is_loopback_url("http://localhost:8787"));
        assert!(is_loopback_url("http://[::1]:8787"));
        assert!(!is_loopback_url(
            "http://localhost:secret@evil.example:8787"
        ));
        assert!(!is_loopback_url("https://forge.example.invalid:8443"));
        assert!(!is_loopback_url("not a url"));
    }

    #[test]
    fn precondition_matcher_catches_digest_mismatch() {
        assert!(is_precondition_message(
            "assignment digest does not match reviewed assignment"
        ));
        let err = map_local_error(anyhow::anyhow!(
            "assignment digest does not match reviewed assignment"
        ));
        assert_eq!(
            err.downcast_ref::<ExitError>().unwrap().code,
            ExitCode::PreconditionRefused
        );
    }
}
