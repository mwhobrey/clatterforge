//! CLI transport abstraction over local `TaskService` and HTTP `clatterforge serve` (ADR 0019).

use crate::board::{Detail, Row};
use crate::service::{ClearOutcome, ClearScope, RunOutcome, StopAllOutcome, TaskService};
use crate::stop::StopState;
use anyhow::Result;
use std::path::{Path, PathBuf};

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
}

pub struct ForgeClient {
    state_dir: PathBuf,
    kind: TransportKind,
}

impl ForgeClient {
    pub fn local_only(state_dir: PathBuf) -> Self {
        Self {
            state_dir,
            kind: TransportKind::Local,
        }
    }

    pub fn kind(&self) -> TransportKind {
        self.kind.clone()
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn board(&self) -> Result<Vec<Row>> {
        TaskService::open(&self.state_dir)?.board()
    }

    pub fn detail(&self, id: &str, preview_bytes: Option<usize>) -> Result<Detail> {
        TaskService::open(&self.state_dir)?.detail(id, preview_bytes)
    }

    pub fn approve(&self, id: &str, revision: u64, digest: &str, by: &str) -> Result<Detail> {
        TaskService::open(&self.state_dir)?.approve(id, revision, digest, by)
    }

    pub fn run(&self, id: &str, revision: u64) -> Result<RunOutcome> {
        TaskService::open(&self.state_dir)?.run(id, revision)
    }

    pub fn cancel(&self, id: &str, revision: u64, by: Option<&str>) -> Result<Detail> {
        TaskService::open(&self.state_dir)?.cancel(id, revision, by)
    }

    pub fn reconcile(&self, id: &str, revision: u64) -> Result<Detail> {
        TaskService::open(&self.state_dir)?.reconcile(id, revision)
    }

    pub fn review_with_comments(
        &self,
        id: &str,
        revision: u64,
        digest: &str,
        by: &str,
        accept: bool,
        comments: Vec<crate::store::ReviewComment>,
    ) -> Result<Detail> {
        TaskService::open(&self.state_dir)?
            .review_with_comments(id, revision, digest, by, accept, comments)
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
        TaskService::open(&self.state_dir)?.retry(
            id,
            revision,
            by,
            reset_workspace,
            from_step,
            extra_steps,
            guidance,
        )
    }

    pub fn add_dependency(&self, id: &str, on: &str) -> Result<()> {
        TaskService::open(&self.state_dir)?.add_dependency(id, on)
    }

    pub fn leases(&self) -> Result<Vec<serde_json::Value>> {
        TaskService::open(&self.state_dir)?.leases()
    }

    pub fn acknowledge_lease(&self, resource: &str, by: &str, reason: &str) -> Result<()> {
        TaskService::open(&self.state_dir)?.acknowledge_lease(resource, by, reason)
    }

    pub fn delete_task(&self, id: &str) -> Result<String> {
        TaskService::open(&self.state_dir)?.delete_task(id)
    }

    pub fn clear_tasks(&self, scope: ClearScope) -> Result<ClearOutcome> {
        TaskService::open(&self.state_dir)?.clear_tasks(scope)
    }

    pub fn stop_state(&self) -> Result<StopState> {
        TaskService::open(&self.state_dir)?.stop_state()
    }

    pub fn stop_all(&self, by: &str, reason: &str) -> Result<StopAllOutcome> {
        TaskService::open(&self.state_dir)?.stop_all(by, reason)
    }

    pub fn resume(&self, by: &str, reason: &str) -> Result<StopState> {
        TaskService::open(&self.state_dir)?.resume(by, reason)
    }
}
