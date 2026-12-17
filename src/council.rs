//! Multi-model, multi-round adversarial reasoning engine (`CF // COUNCIL`).
//!
//! A Council is a read-only sibling to [`crate::race::Races`]. Instead of generating code
//! patches across parallel worktrees, 2..=4 seats scrutinize either an `awaiting_approval`
//! workflow's immutable `context-pack` (Mode A: Planning) or a candidate tree + unified diff
//! (Mode B: Review) across 1..=2 rounds, then deterministically compile a bounded dossier with
//! full SHA-256 receipts.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    agent_preset::AgentPresets,
    agentlet::{configure_environment_with, extract_json_payload_from_receipt, validate_command},
    agents::{AgentBackend, AgentStatus, Agents, apply_read_only_flags},
    coordination::Coordination,
    digest, ensure_table_schema, now, open_sqlite_with_retry,
    process::{OwnedProcess, ProcessControl},
    repository::{Repository, canonical, git, git_text},
    runner::{artifact, process_receipt, validate_artifact},
    service::{TaskService, with_repository_lease},
    stop::GlobalStop,
    store::{Artifact, ProcessReceipt},
    workflow::{
        MAX_FALSIFICATION_CASE_BYTES, MAX_FALSIFICATION_CASES, MAX_OPERATOR_PLAN_BYTES, Workflows,
        validate_falsification_cases,
    },
    workflow_workspace::{Checkpoint, candidate_tree, changed, stage_changes, validate_checkpoint},
};

pub const MIN_SEATS: usize = 2;
pub const MAX_SEATS: usize = 4;
pub const MIN_ROUNDS: u8 = 1;
pub const MAX_ROUNDS: u8 = 2;
pub const MAX_SEAT_REPORT_BYTES: usize = 6 * 1024;
pub const MAX_DOSSIER_BYTES: usize = MAX_OPERATOR_PLAN_BYTES;
const MAX_LOCAL_REVIEW_DIFF_BYTES: usize = 128 * 1024;

static WORKTREE_GIT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CouncilMode {
    Planning {
        workflow_id: String,
    },
    Review {
        target_task_id: String,
        target_engine: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "label", rename_all = "snake_case")]
pub enum CouncilLens {
    Auditor,
    Falsifier,
    Guardian,
    Synthesizer,
    Custom(String),
}

impl CouncilLens {
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        ensure!(
            !trimmed.is_empty() && trimmed.len() <= 256 && !trimmed.contains('\0'),
            "council lens must be 1..=256 bytes without NUL"
        );
        Ok(match trimmed.to_ascii_lowercase().as_str() {
            "auditor" => Self::Auditor,
            "falsifier" => Self::Falsifier,
            "guardian" => Self::Guardian,
            "synthesizer" => Self::Synthesizer,
            _ => Self::Custom(trimmed.to_string()),
        })
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Auditor => "auditor",
            Self::Falsifier => "falsifier",
            Self::Guardian => "guardian",
            Self::Synthesizer => "synthesizer",
            Self::Custom(s) => s.as_str(),
        }
    }

    pub fn directive(&self) -> &str {
        match self {
            Self::Auditor => {
                "Primary-Source Auditor: verify every assumption and peer claim directly against the bounded context and repository files at HEAD; flag uncited or contradicted claims."
            }
            Self::Falsifier => {
                "Falsifier & Edge-Case Hunter: actively try to break proposed designs or diffs with boundary conditions, null/empty inputs, race conditions, and concrete falsification_cases."
            }
            Self::Guardian => {
                "Scope & Invariant Guardian: check file-scope boundaries, approval/revision invariants, security limits, and failure/recovery paths."
            }
            Self::Synthesizer => {
                "Adversarial Synthesizer: compare competing hypotheses, isolate root causes of disagreement, and sharpen concrete checks without smoothing away live disputes."
            }
            Self::Custom(text) => text.as_str(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CouncilStatus {
    AwaitingApproval,
    Approved,
    Round1Running,
    Round1Complete,
    Round1Partial,
    Round2Running,
    Round2Complete,
    Round2Partial,
    Failed,
    Unknown,
    Promoted,
    Closed,
}

impl CouncilStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AwaitingApproval => "awaiting_approval",
            Self::Approved => "approved",
            Self::Round1Running => "round1_running",
            Self::Round1Complete => "round1_complete",
            Self::Round1Partial => "round1_partial",
            Self::Round2Running => "round2_running",
            Self::Round2Complete => "round2_complete",
            Self::Round2Partial => "round2_partial",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Promoted => "promoted",
            Self::Closed => "closed",
        }
    }
}

fn validate_non_empty_bounded(text: &str, max_bytes: usize, label: &str) -> Result<()> {
    ensure!(
        !text.trim().is_empty() && text.len() <= max_bytes && !text.contains('\0'),
        "{label} must be 1..={max_bytes} bytes without NUL"
    );
    Ok(())
}

fn validate_string_list(
    items: &[String],
    max_items: usize,
    max_item_bytes: usize,
    label: &str,
) -> Result<()> {
    ensure!(
        items.len() <= max_items,
        "{label} exceeds maximum of {max_items} items"
    );
    for item in items {
        validate_non_empty_bounded(item, max_item_bytes, label)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CouncilRound1Report {
    pub schema_version: u32,
    pub summary: String,
    pub assumptions_to_verify: Vec<String>,
    pub proposed_steps_or_findings: Vec<String>,
    pub risks: Vec<String>,
    pub falsification_cases: Vec<String>,
}

impl CouncilRound1Report {
    pub fn parse(text: &str) -> Result<Self> {
        ensure!(
            text.len() <= MAX_SEAT_REPORT_BYTES,
            "council round 1 output exceeds {MAX_SEAT_REPORT_BYTES} bytes"
        );
        let report: Self =
            serde_json::from_str(text).context("invalid COUNCIL_CONTRACT_V1 round 1 JSON")?;
        ensure!(
            report.schema_version == 1,
            "unsupported COUNCIL_CONTRACT_V1 schema_version"
        );
        validate_non_empty_bounded(&report.summary, 1500, "summary")?;
        validate_string_list(
            &report.assumptions_to_verify,
            8,
            512,
            "assumptions_to_verify",
        )?;
        validate_string_list(
            &report.proposed_steps_or_findings,
            10,
            512,
            "proposed_steps_or_findings",
        )?;
        validate_string_list(&report.risks, 8, 512, "risks")?;
        validate_string_list(
            &report.falsification_cases,
            8,
            MAX_FALSIFICATION_CASE_BYTES,
            "falsification_cases",
        )?;
        Ok(report)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerChallenge {
    pub target_seat: String,
    pub claim: String,
    pub critique: String,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dispute {
    pub topic: String,
    pub positions: Vec<String>,
    pub why_unresolved: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CouncilRound2Report {
    pub schema_version: u32,
    pub summary: String,
    pub agreements: Vec<String>,
    pub challenges: Vec<PeerChallenge>,
    pub unresolved_disputes: Vec<Dispute>,
    pub falsification_cases: Vec<String>,
}

impl CouncilRound2Report {
    pub fn parse(text: &str, self_seat: &SeatSpec, peer_seats: &[&SeatSpec]) -> Result<Self> {
        ensure!(
            text.len() <= MAX_SEAT_REPORT_BYTES,
            "council round 2 output exceeds {MAX_SEAT_REPORT_BYTES} bytes"
        );
        let mut report: Self =
            serde_json::from_str(text).context("invalid COUNCIL_CONTRACT_V1 round 2 JSON")?;
        ensure!(
            report.schema_version == 1,
            "unsupported COUNCIL_CONTRACT_V1 schema_version"
        );
        validate_non_empty_bounded(&report.summary, 1500, "summary")?;
        validate_string_list(&report.agreements, 8, 512, "agreements")?;
        ensure!(
            report.challenges.len() <= 10,
            "challenges exceeds maximum of 10 items"
        );
        if !peer_seats.is_empty() {
            ensure!(
                !report.challenges.is_empty(),
                "round 2 anti-sycophancy check requires at least 1 peer challenge when round 1 peers succeeded"
            );
        }
        for ch in &mut report.challenges {
            validate_non_empty_bounded(&ch.target_seat, 128, "challenge.target_seat")?;
            validate_non_empty_bounded(&ch.claim, 512, "challenge.claim")?;
            validate_non_empty_bounded(&ch.critique, 768, "challenge.critique")?;
            validate_non_empty_bounded(&ch.evidence, 512, "challenge.evidence")?;
            let matched = resolve_peer_seat(peer_seats, &ch.target_seat)?;
            let Some(peer) = matched else {
                if ch.target_seat == self_seat.seat_id || ch.target_seat == self_seat.preset {
                    bail!(
                        "round 2 challenge cannot target self seat '{}'",
                        ch.target_seat
                    );
                }
                bail!(
                    "round 2 challenge targets unknown or absent round 1 seat '{}'",
                    ch.target_seat
                );
            };
            ch.target_seat = peer.seat_id.clone();
        }
        ensure!(
            report.unresolved_disputes.len() <= 8,
            "unresolved_disputes exceeds maximum of 8 items"
        );
        for dispute in &report.unresolved_disputes {
            validate_non_empty_bounded(&dispute.topic, 256, "dispute.topic")?;
            ensure!(
                (2..=4).contains(&dispute.positions.len()),
                "dispute.positions must contain 2..=4 positions"
            );
            for pos in &dispute.positions {
                validate_non_empty_bounded(pos, 512, "dispute.position")?;
            }
            validate_non_empty_bounded(&dispute.why_unresolved, 512, "dispute.why_unresolved")?;
        }
        validate_string_list(
            &report.falsification_cases,
            8,
            MAX_FALSIFICATION_CASE_BYTES,
            "falsification_cases",
        )?;
        Ok(report)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeatSpec {
    pub seat_id: String,
    pub preset: String,
    pub lens: CouncilLens,
    pub backend: AgentBackend,
    pub generation_timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_idle_timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_passthrough: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeatRunRecord {
    pub seat_id: String,
    pub round: u8,
    /// `succeeded` or `failed`.
    pub status: String,
    pub zero_diff_passed: bool,
    pub contract_valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<Artifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<ProcessReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub completed_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CouncilInput {
    pub artifact: Artifact,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_tree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_artifact: Option<Artifact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_assignment_digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CouncilDossier {
    pub markdown_artifact: Artifact,
    pub json_artifact: Artifact,
    pub falsification_cases: Vec<String>,
    pub unresolved_disputes_count: usize,
    pub generated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CouncilEvent {
    pub at: u64,
    pub stage: String,
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Council {
    pub id: String,
    pub revision: u64,
    pub mode: CouncilMode,
    pub status: CouncilStatus,
    pub repository: Repository,
    pub objective: String,
    pub acceptance: String,
    pub rounds: u8,
    pub seats: Vec<SeatSpec>,
    pub input: CouncilInput,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub round1_runs: Vec<SeatRunRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub round2_runs: Vec<SeatRunRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prior_attempts: Vec<SeatRunRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dossier: Option<CouncilDossier>,
    pub created_by: String,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<CouncilEvent>,
}

pub struct Councils {
    connection: Connection,
    root: PathBuf,
}

fn resolve_peer_seat<'a>(peer_seats: &[&'a SeatSpec], label: &str) -> Result<Option<&'a SeatSpec>> {
    if let Some(exact) = peer_seats.iter().copied().find(|p| p.seat_id == label) {
        return Ok(Some(exact));
    }
    let by_preset: Vec<&SeatSpec> = peer_seats
        .iter()
        .copied()
        .filter(|p| p.preset == label)
        .collect();
    match by_preset.len() {
        0 => Ok(None),
        1 => Ok(Some(by_preset[0])),
        _ => bail!("ambiguous seat label '{label}'; use exact seat_id"),
    }
}

fn resolve_council_seat<'a>(seats: &'a [SeatSpec], label: &str) -> Result<&'a SeatSpec> {
    if let Some(exact) = seats.iter().find(|s| s.seat_id == label) {
        return Ok(exact);
    }
    let by_preset: Vec<&SeatSpec> = seats.iter().filter(|s| s.preset == label).collect();
    match by_preset.len() {
        0 => bail!("unknown seat '{label}'"),
        1 => Ok(by_preset[0]),
        _ => bail!("ambiguous seat label '{label}'; use exact seat_id"),
    }
}

fn sanitize_seat_id(preset: &str) -> Option<String> {
    if !preset.is_empty()
        && preset.len() <= 48
        && preset
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        Some(preset.to_string())
    } else {
        None
    }
}

fn allocate_fallback_seat_id(
    seen_seat_ids: &BTreeSet<String>,
    reserved_names: &BTreeSet<String>,
) -> String {
    let mut n = 1usize;
    loop {
        let candidate = format!("seat-{n}");
        if !seen_seat_ids.contains(&candidate) && !reserved_names.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn parse_seat_specs(
    root: &Path,
    expected_repo_checkout: &Path,
    raw_specs: &[String],
) -> Result<Vec<SeatSpec>> {
    ensure!(
        (MIN_SEATS..=MAX_SEATS).contains(&raw_specs.len()),
        "a council needs {MIN_SEATS} to {MAX_SEATS} seats"
    );
    let default_lenses = [
        CouncilLens::Auditor,
        CouncilLens::Falsifier,
        CouncilLens::Guardian,
        CouncilLens::Synthesizer,
    ];
    let catalog = AgentPresets::open(root)?;
    let expected_repo = canonical(expected_repo_checkout)?;
    let mut seen_presets = BTreeSet::new();
    let mut parsed_entries = Vec::with_capacity(raw_specs.len());

    for (idx, raw) in raw_specs.iter().enumerate() {
        let (preset_name, lens) = match raw.split_once('=') {
            Some((p, l)) => (p.trim(), CouncilLens::parse(l)?),
            None => (
                raw.trim(),
                default_lenses[idx % default_lenses.len()].clone(),
            ),
        };
        ensure!(!preset_name.is_empty(), "seat preset name cannot be empty");
        ensure!(
            seen_presets.insert(preset_name.to_string()),
            "council seat presets must be distinct ({preset_name} repeated)"
        );
        let preset = catalog.get(preset_name)?;
        ensure!(
            canonical(&preset.repository)? == expected_repo,
            "council seat preset '{}' targets a different repository",
            preset.name
        );
        preset
            .backend
            .validate()
            .with_context(|| format!("seat preset '{}' backend validation failed", preset.name))?;
        parsed_entries.push((preset, lens));
    }

    let reserved_names: BTreeSet<String> = parsed_entries
        .iter()
        .map(|(preset, _)| preset.name.clone())
        .collect();
    let mut seen_seat_ids = BTreeSet::new();
    let mut seats = Vec::with_capacity(parsed_entries.len());

    for (preset, lens) in parsed_entries {
        let seat_id = match sanitize_seat_id(&preset.name) {
            Some(candidate) if seen_seat_ids.insert(candidate.clone()) => candidate,
            _ => {
                let fallback = allocate_fallback_seat_id(&seen_seat_ids, &reserved_names);
                seen_seat_ids.insert(fallback.clone());
                fallback
            }
        };
        seats.push(SeatSpec {
            seat_id,
            preset: preset.name,
            lens,
            backend: preset.backend,
            generation_timeout_ms: preset.generation_timeout_ms,
            generation_idle_timeout_ms: preset.generation_idle_timeout_ms,
            env_passthrough: preset.env_passthrough,
        });
    }
    Ok(seats)
}

fn council_dir(root: &Path, council_id: &str) -> PathBuf {
    root.join("council").join(council_id)
}

struct WorktreeGuard {
    repo_checkout: PathBuf,
    workspace: PathBuf,
}

impl Drop for WorktreeGuard {
    fn drop(&mut self) {
        let _guard = WORKTREE_GIT_LOCK.lock().ok();
        let _ = git(
            &self.repo_checkout,
            &[
                "worktree",
                "remove",
                "--force",
                &self.workspace.to_string_lossy(),
            ],
        );
        if self.workspace.exists() {
            let _ = fs::remove_dir_all(&self.workspace);
        }
        let _ = git(&self.repo_checkout, &["worktree", "prune"]);
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn truncate_utf8_with_notice(text: &str, max_bytes: usize, notice: &str) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let keep = max_bytes.saturating_sub(notice.len());
    let mut end = keep.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", &text[..end], notice)
}

impl Councils {
    pub fn open(root: &Path) -> Result<Self> {
        let root = canonical(root)?;
        let connection = open_sqlite_with_retry(&root.join("state.sqlite"), 1)?;
        ensure_table_schema(
            &connection,
            "agent_councils",
            "CREATE TABLE IF NOT EXISTS agent_councils(id TEXT PRIMARY KEY, record TEXT NOT NULL);",
        )?;
        Ok(Self { connection, root })
    }

    pub fn get(&self, id: &str) -> Result<Council> {
        let record: Option<String> = self
            .connection
            .query_row("SELECT record FROM agent_councils WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(serde_json::from_str(&record.context("unknown council")?)?)
    }

    pub fn list(&self) -> Result<Vec<Council>> {
        let mut stmt = self
            .connection
            .prepare("SELECT record FROM agent_councils ORDER BY rowid DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    fn insert_new(&self, council: &Council) -> Result<()> {
        self.connection.execute(
            "INSERT INTO agent_councils(id, record) VALUES (?1, ?2)",
            params![council.id, serde_json::to_string(council)?],
        )?;
        Ok(())
    }

    fn save_expected(&self, council: &Council, expected_revision: u64) -> Result<()> {
        ensure!(
            council.revision == expected_revision + 1,
            "council revision conflict"
        );
        self.connection.execute_batch("BEGIN IMMEDIATE;")?;
        let res = (|| -> Result<()> {
            let current_raw: Option<String> = self
                .connection
                .query_row(
                    "SELECT record FROM agent_councils WHERE id=?1",
                    [&council.id],
                    |r| r.get(0),
                )
                .optional()?;
            let current: Council = serde_json::from_str(&current_raw.context("unknown council")?)?;
            ensure!(
                current.revision == expected_revision,
                "council revision conflict (expected {expected_revision}, actual {})",
                current.revision
            );
            self.connection.execute(
                "UPDATE agent_councils SET record=?2 WHERE id=?1",
                params![council.id, serde_json::to_string(council)?],
            )?;
            Ok(())
        })();
        if res.is_ok() {
            self.connection.execute_batch("COMMIT;")?;
        } else {
            let _ = self.connection.execute_batch("ROLLBACK;");
        }
        res
    }

    fn event(council: &mut Council, stage: &str, by: &str, note: Option<String>) {
        council.events.push(CouncilEvent {
            at: now(),
            stage: stage.to_string(),
            by: by.to_string(),
            note,
        });
    }

    /// SHA-256 digest binding the council's mode, repository base, round count, input artifacts,
    /// and every seat's preset, lens, and pinned backend binary/model.
    pub fn approval_digest(&self, council: &Council) -> Result<String> {
        let payload = json!({
            "id": council.id,
            "mode": council.mode,
            "repository_identity": council.repository.identity,
            "repository_base": council.repository.base,
            "rounds": council.rounds,
            "input": {
                "artifact_hash": council.input.artifact.hash,
                "candidate_tree": council.input.candidate_tree,
                "diff_hash": council.input.diff_artifact.as_ref().map(|d| &d.hash),
                "changed_files": council.input.changed_files,
                "target_assignment_digest": council.input.target_assignment_digest,
            },
            "seats": council.seats.iter().map(|s| json!({
                "seat_id": s.seat_id,
                "preset": s.preset,
                "lens": s.lens,
                "backend": s.backend,
                "generation_timeout_ms": s.generation_timeout_ms,
                "generation_idle_timeout_ms": s.generation_idle_timeout_ms,
                "env_passthrough": s.env_passthrough,
            })).collect::<Vec<_>>(),
        });
        Ok(digest(&serde_json::to_vec(&payload)?))
    }

    pub fn create_planning(
        &mut self,
        workflow_id: &str,
        seat_specs: &[String],
        rounds: u8,
        by: &str,
    ) -> Result<Council> {
        ensure!(!by.trim().is_empty(), "operator label required");
        ensure!(
            (MIN_ROUNDS..=MAX_ROUNDS).contains(&rounds),
            "council rounds must be {MIN_ROUNDS}..={MAX_ROUNDS}"
        );
        let workflows = Workflows::open(&self.root)?;
        let w = workflows.get(workflow_id)?;
        ensure!(
            w.status == AgentStatus::AwaitingApproval,
            "planning council requires a workflow awaiting approval (status is {:?})",
            w.status
        );
        let repo = w.assignment.profile.repository.clone();
        let target_assignment_digest = w.assignment.digest()?;
        let seats = parse_seat_specs(&self.root, &repo.checkout, seat_specs)?;
        let pack = workflows.context_pack(workflow_id)?;

        let id = uuid::Uuid::new_v4().to_string();
        let dir = council_dir(&self.root, &id);
        fs::create_dir_all(&dir)?;
        let input_artifact = artifact(&dir.join("input.md"), pack.as_bytes())?;

        let mut council = Council {
            id,
            revision: 1,
            mode: CouncilMode::Planning {
                workflow_id: workflow_id.to_string(),
            },
            status: CouncilStatus::AwaitingApproval,
            repository: repo,
            objective: w.assignment.objective,
            acceptance: w.assignment.acceptance,
            rounds,
            seats,
            input: CouncilInput {
                artifact: input_artifact,
                candidate_tree: None,
                diff_artifact: None,
                changed_files: Vec::new(),
                target_assignment_digest: Some(target_assignment_digest),
            },
            round1_runs: Vec::new(),
            round2_runs: Vec::new(),
            prior_attempts: Vec::new(),
            dossier: None,
            created_by: by.trim().to_string(),
            created_at: now(),
            approved_by: None,
            approved_at: None,
            approval_digest: None,
            events: Vec::new(),
        };
        Self::event(
            &mut council,
            "council_created",
            by,
            Some("mode=planning".into()),
        );
        self.insert_new(&council)?;
        Ok(council)
    }

    pub fn create_review(
        &mut self,
        task_id: &str,
        seat_specs: &[String],
        rounds: u8,
        by: &str,
    ) -> Result<Council> {
        ensure!(!by.trim().is_empty(), "operator label required");
        ensure!(
            (MIN_ROUNDS..=MAX_ROUNDS).contains(&rounds),
            "council rounds must be {MIN_ROUNDS}..={MAX_ROUNDS}"
        );
        let resolved_id = TaskService::open(&self.root)
            .and_then(|svc| svc.resolve(task_id))
            .unwrap_or_else(|_| task_id.to_string());

        let agents = Agents::open(&self.root)?;
        let (repo, objective, acceptance, target_engine, tree, changed_files, diff) =
            if let Ok(task) = agents.task(&resolved_id) {
                let repo = task.assignment.repository.clone();
                let (tree, changed_files, diff) = if task.assignment.workspace.exists() {
                    let scope = task
                        .assignment
                        .shared_workspace
                        .as_ref()
                        .map(|s| s.candidate_scope.clone())
                        .unwrap_or_else(|| task.assignment.spec.allowed_files.clone());
                    let tree =
                        candidate_tree(&self.root, &task.assignment.workspace, &repo.base, &scope)?;
                    let extra_changes =
                        changed(&self.root, &task.assignment.workspace, &tree, &scope)?;
                    ensure!(
                        extra_changes.is_empty(),
                        "candidate workspace has changes outside approved scope: {}",
                        extra_changes.join(", ")
                    );
                    let checkpoint = Checkpoint {
                        tree: tree.clone(),
                        reference: String::new(),
                    };
                    let changed_files = stage_changes(&repo, &repo.base, &checkpoint)?;
                    let diff = git(
                        &repo.checkout,
                        &[
                            "diff",
                            "--binary",
                            "--no-ext-diff",
                            "--no-textconv",
                            "--no-renames",
                            &repo.base,
                            &tree,
                            "--",
                        ],
                    )?;
                    (tree, changed_files, diff)
                } else if let (Some(rc), Some(patch_art)) = (&task.review_context, &task.patch) {
                    validate_artifact(patch_art)?;
                    let diff = fs::read(&patch_art.path)?;
                    (rc.candidate_tree.clone(), rc.changed_files.clone(), diff)
                } else {
                    bail!(
                        "agent task '{}' has no candidate workspace or diff to review",
                        resolved_id
                    );
                };
                (
                    repo,
                    task.assignment.spec.objective,
                    task.assignment.spec.acceptance,
                    "agents".to_string(),
                    tree,
                    changed_files,
                    diff,
                )
            } else {
                let workflows = Workflows::open(&self.root)?;
                let w = workflows.get(&resolved_id).with_context(|| {
                    format!("task '{task_id}' not found in agents or workflows")
                })?;
                let checkpoint = w
                    .steps
                    .iter()
                    .rev()
                    .find_map(|s| s.checkpoint.as_ref())
                    .context("workflow has no candidate checkpoint to review")?;
                let repo = w.assignment.profile.repository.clone();
                validate_checkpoint(&repo, checkpoint)?;
                let changed_files = stage_changes(&repo, &repo.base, checkpoint)?;
                let diff = git(
                    &repo.checkout,
                    &[
                        "diff",
                        "--binary",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--no-renames",
                        &repo.base,
                        &checkpoint.tree,
                        "--",
                    ],
                )?;
                (
                    repo,
                    w.assignment.objective,
                    w.assignment.acceptance,
                    "workflows".to_string(),
                    checkpoint.tree.clone(),
                    changed_files,
                    diff,
                )
            };

        ensure!(
            !diff.is_empty(),
            "candidate diff is empty; nothing to review"
        );
        ensure!(
            diff.len() <= 4 * 1024 * 1024,
            "candidate diff exceeds 4 MiB"
        );
        let seats = parse_seat_specs(&self.root, &repo.checkout, seat_specs)?;

        let id = uuid::Uuid::new_v4().to_string();
        let dir = council_dir(&self.root, &id);
        fs::create_dir_all(&dir)?;
        let diff_artifact = artifact(&dir.join("candidate.diff"), &diff)?;
        let inline_diff = if diff.len() <= 8192 {
            String::from_utf8(diff).ok()
        } else {
            None
        };

        let mut brief = format!(
            "# Adversarial review brief for {target_engine} task {resolved_id}\n\n\
             - Repository: {}\n\
             - Base commit: {}\n\
             - Candidate tree: {tree}\n\
             - Diff artifact: {} (sha256: {}, {} bytes)\n\
             - Changed files ({}): {}\n\n\
             ## Objective\n\n{}\n\n## Acceptance\n\n{}\n",
            repo.identity,
            repo.base,
            diff_artifact.path.display(),
            diff_artifact.hash,
            diff_artifact.bytes,
            changed_files.len(),
            changed_files.join(", "),
            objective.trim(),
            acceptance.trim(),
        );
        if let Some(inline) = inline_diff {
            brief.push_str("\n## Candidate diff (inline excerpt)\n\n```diff\n");
            brief.push_str(&inline);
            if !inline.ends_with('\n') {
                brief.push('\n');
            }
            brief.push_str("```\n");
        } else {
            brief.push_str("\n(Diff exceeds 8 KiB inline bound; inspect the immutable diff artifact path above.)\n");
        }
        let input_artifact = artifact(&dir.join("input.md"), brief.as_bytes())?;

        let mut council = Council {
            id,
            revision: 1,
            mode: CouncilMode::Review {
                target_task_id: resolved_id,
                target_engine,
            },
            status: CouncilStatus::AwaitingApproval,
            repository: repo,
            objective,
            acceptance,
            rounds,
            seats,
            input: CouncilInput {
                artifact: input_artifact,
                candidate_tree: Some(tree),
                diff_artifact: Some(diff_artifact),
                changed_files,
                target_assignment_digest: None,
            },
            round1_runs: Vec::new(),
            round2_runs: Vec::new(),
            prior_attempts: Vec::new(),
            dossier: None,
            created_by: by.trim().to_string(),
            created_at: now(),
            approved_by: None,
            approved_at: None,
            approval_digest: None,
            events: Vec::new(),
        };
        Self::event(
            &mut council,
            "council_created",
            by,
            Some("mode=review".into()),
        );
        self.insert_new(&council)?;
        Ok(council)
    }

    pub fn approve(&mut self, id: &str, expected_digest: &str, by: &str) -> Result<Council> {
        ensure!(!by.trim().is_empty(), "approver label required");
        let mut council = self.get(id)?;
        ensure!(
            council.status == CouncilStatus::AwaitingApproval,
            "council is {}, not awaiting approval",
            council.status.as_str()
        );
        let actual_digest = self.approval_digest(&council)?;
        ensure!(
            actual_digest == expected_digest.trim(),
            "current council approval digest required"
        );
        let expected_rev = council.revision;
        council.status = CouncilStatus::Approved;
        council.revision += 1;
        council.approved_by = Some(by.trim().to_string());
        council.approved_at = Some(now());
        council.approval_digest = Some(actual_digest);
        Self::event(&mut council, "council_approved", by, None);
        self.save_expected(&council, expected_rev)?;
        Ok(council)
    }

    pub fn run(&mut self, id: &str, by: &str) -> Result<Council> {
        ensure!(!by.trim().is_empty(), "operator label required");
        GlobalStop::open(&self.root)?
            .state()?
            .ensure_admission_allowed()?;

        let mut council = self.get(id)?;
        let dossier_pending_only = council.dossier.is_none()
            && ((council.rounds == 1 && council.status == CouncilStatus::Round1Complete)
                || (council.rounds == 2 && council.status == CouncilStatus::Round2Complete));
        if dossier_pending_only {
            let expected_rev = council.revision;
            council.dossier = Some(compile_dossier(&self.root, &council)?);
            council.revision += 1;
            Self::event(&mut council, "dossier_compiled", by, None);
            self.save_expected(&council, expected_rev)?;
            return Ok(council);
        }

        let starting_from_round2 = council.status == CouncilStatus::Round1Complete
            && council.rounds == 2
            && council.round2_runs.is_empty();
        ensure!(
            council.status == CouncilStatus::Approved || starting_from_round2,
            "council is {}, not ready to run",
            council.status.as_str()
        );

        // Validate host inputs and prior-round artifacts before acquiring the repository lease or
        // mutating council status.
        validate_artifact(&council.input.artifact)?;
        if let Some(diff) = &council.input.diff_artifact {
            validate_artifact(diff)?;
        }
        if starting_from_round2 {
            let _ = validated_round1_artifacts(&council)?;
        }

        let root = self.root.clone();
        let repo_identity = council.repository.identity.clone();
        let council_id = council.id.clone();

        if !starting_from_round2 {
            let by_owned = by.to_string();
            council =
                with_repository_lease(&root, repo_identity.clone(), council_id.clone(), || {
                    let store = Councils::open(&root)?;
                    let mut current = store.get(&council_id)?;
                    ensure!(
                        current.status == CouncilStatus::Approved,
                        "council is {}, not approved",
                        current.status.as_str()
                    );
                    let expected_rev = current.revision;
                    current.status = CouncilStatus::Round1Running;
                    current.revision += 1;
                    Self::event(&mut current, "round1_started", &by_owned, None);
                    store.save_expected(&current, expected_rev)?;

                    let seats = current.seats.clone();
                    let runs = run_round_parallel(&root, &current, 1, &seats, &[])?;

                    let mut after = store.get(&council_id)?;
                    let after_rev = after.revision;
                    after.round1_runs = runs;
                    let succeeded = after
                        .round1_runs
                        .iter()
                        .filter(|r| r.status == "succeeded")
                        .count();
                    if succeeded == 0 {
                        after.status = CouncilStatus::Failed;
                        after.revision += 1;
                        Self::event(
                            &mut after,
                            "round1_failed",
                            &by_owned,
                            Some("0 seats succeeded".into()),
                        );
                    } else if succeeded < after.seats.len() {
                        let total_seats = after.seats.len();
                        after.status = CouncilStatus::Round1Partial;
                        after.revision += 1;
                        Self::event(
                            &mut after,
                            "round1_partial",
                            &by_owned,
                            Some(format!("{succeeded}/{total_seats} seats succeeded")),
                        );
                    } else {
                        after.status = CouncilStatus::Round1Complete;
                        after.revision += 1;
                        Self::event(&mut after, "round1_completed", &by_owned, None);
                    }
                    store.save_expected(&after, after_rev)?;
                    Ok(after)
                })?;

            if council.status != CouncilStatus::Round1Complete {
                return Ok(council);
            }
            if council.rounds == 1 {
                let expected_rev = council.revision;
                council.dossier = Some(compile_dossier(&root, &council)?);
                council.revision += 1;
                Self::event(&mut council, "dossier_compiled", by, None);
                self.save_expected(&council, expected_rev)?;
                return Ok(council);
            }
        }

        // Round 2 across all Round 1 seats.
        GlobalStop::open(&self.root)?
            .state()?
            .ensure_admission_allowed()?;
        let round1_artifacts = validated_round1_artifacts(&council)?;
        let by_owned = by.to_string();
        council = with_repository_lease(&root, repo_identity, council_id.clone(), || {
            let store = Councils::open(&root)?;
            let mut current = store.get(&council_id)?;
            ensure!(
                current.status == CouncilStatus::Round1Complete
                    && current.rounds == 2
                    && current.round2_runs.is_empty(),
                "council is {}, not ready for round 2",
                current.status.as_str()
            );
            let expected_rev = current.revision;
            current.status = CouncilStatus::Round2Running;
            current.revision += 1;
            Self::event(&mut current, "round2_started", &by_owned, None);
            store.save_expected(&current, expected_rev)?;

            let seats = current.seats.clone();
            let runs = run_round_parallel(&root, &current, 2, &seats, &round1_artifacts)?;

            let mut after = store.get(&council_id)?;
            let after_rev = after.revision;
            after.round2_runs = runs;
            record_round2_outcome(&mut after, seats.len(), &by_owned);
            store.save_expected(&after, after_rev)?;
            Ok(after)
        })?;

        if council.status == CouncilStatus::Round2Complete {
            let expected_rev = council.revision;
            council.dossier = Some(compile_dossier(&self.root, &council)?);
            council.revision += 1;
            Self::event(&mut council, "dossier_compiled", by, None);
            self.save_expected(&council, expected_rev)?;
        }
        Ok(council)
    }

    pub fn retry_seat(&mut self, id: &str, seat: &str, by: &str) -> Result<Council> {
        ensure!(!by.trim().is_empty(), "operator label required");
        GlobalStop::open(&self.root)?
            .state()?
            .ensure_admission_allowed()?;

        let council = self.get(id)?;
        let round: u8 = match council.status {
            CouncilStatus::Round1Partial => 1,
            CouncilStatus::Round2Partial => 2,
            other => bail!(
                "retry-seat requires round1_partial or round2_partial (council is {})",
                other.as_str()
            ),
        };
        let target_seat = resolve_council_seat(&council.seats, seat)?.clone();

        let prior_run = if round == 1 {
            council
                .round1_runs
                .iter()
                .find(|r| r.seat_id == target_seat.seat_id)
        } else {
            council
                .round2_runs
                .iter()
                .find(|r| r.seat_id == target_seat.seat_id)
        }
        .with_context(|| {
            format!(
                "missing round {round} record for seat '{}'",
                target_seat.seat_id
            )
        })?;
        ensure!(
            prior_run.status == "failed",
            "seat '{}' has status '{}' in round {round}; refusing replay",
            target_seat.seat_id,
            prior_run.status
        );
        ensure!(
            prior_run.receipt.as_ref().is_none_or(|p| p.tree_terminated),
            "seat '{}' process tree termination is unconfirmed; reconcile before retrying",
            target_seat.seat_id
        );

        let round1_artifacts = if round == 2 {
            validated_round1_artifacts(&council)?
        } else {
            Vec::new()
        };
        validate_artifact(&council.input.artifact)?;
        if let Some(diff) = &council.input.diff_artifact {
            validate_artifact(diff)?;
        }

        let root = self.root.clone();
        let council_id = council.id.clone();
        let by_owned = by.to_string();
        let mut updated = with_repository_lease(
            &root,
            council.repository.identity.clone(),
            council_id.clone(),
            || {
                let store = Councils::open(&root)?;
                let mut current = store.get(&council_id)?;
                let expected_status = if round == 1 {
                    CouncilStatus::Round1Partial
                } else {
                    CouncilStatus::Round2Partial
                };
                ensure!(
                    current.status == expected_status,
                    "council is {}, no longer in {}",
                    current.status.as_str(),
                    expected_status.as_str()
                );
                let attempt = current
                    .prior_attempts
                    .iter()
                    .filter(|r| r.round == round && r.seat_id == target_seat.seat_id)
                    .count()
                    + 2;

                let claim_rev = current.revision;
                current.status = if round == 1 {
                    CouncilStatus::Round1Running
                } else {
                    CouncilStatus::Round2Running
                };
                current.revision += 1;
                Self::event(
                    &mut current,
                    "seat_retry_started",
                    &by_owned,
                    Some(format!(
                        "round={round} seat={} attempt={attempt}",
                        target_seat.seat_id
                    )),
                );
                store.save_expected(&current, claim_rev)?;

                let new_record = match execute_seat(
                    &root,
                    &current,
                    round,
                    &target_seat,
                    &round1_artifacts,
                    attempt,
                ) {
                    Ok(rec) => rec,
                    Err(error) => {
                        let status = if is_uncertain_process_error(&error) {
                            "unknown"
                        } else {
                            "failed"
                        };
                        SeatRunRecord {
                            seat_id: target_seat.seat_id.clone(),
                            round,
                            status: status.into(),
                            zero_diff_passed: false,
                            contract_valid: false,
                            artifact: None,
                            receipt: None,
                            error: Some(format!("{error:#}")),
                            completed_at: now(),
                        }
                    }
                };

                let mut after = store.get(&council_id)?;
                let after_rev = after.revision;
                if round == 1 {
                    if let Some(slot) = after
                        .round1_runs
                        .iter_mut()
                        .find(|r| r.seat_id == target_seat.seat_id)
                    {
                        after.prior_attempts.push(slot.clone());
                        *slot = new_record;
                    }
                    let succeeded = after
                        .round1_runs
                        .iter()
                        .filter(|r| r.status == "succeeded")
                        .count();
                    after.status = if succeeded == after.seats.len() {
                        CouncilStatus::Round1Complete
                    } else {
                        CouncilStatus::Round1Partial
                    };
                } else {
                    if let Some(slot) = after
                        .round2_runs
                        .iter_mut()
                        .find(|r| r.seat_id == target_seat.seat_id)
                    {
                        after.prior_attempts.push(slot.clone());
                        *slot = new_record;
                    }
                    let expected = after.round2_runs.len().max(1);
                    let succeeded = after
                        .round2_runs
                        .iter()
                        .filter(|r| r.status == "succeeded")
                        .count();
                    after.status = if succeeded == expected {
                        CouncilStatus::Round2Complete
                    } else {
                        CouncilStatus::Round2Partial
                    };
                }
                after.revision += 1;
                Self::event(
                    &mut after,
                    "seat_retried",
                    &by_owned,
                    Some(format!("round={round} seat={}", target_seat.seat_id)),
                );
                store.save_expected(&after, after_rev)?;
                Ok(after)
            },
        )?;

        let ready_for_dossier =
            (round == 1 && updated.rounds == 1 && updated.status == CouncilStatus::Round1Complete)
                || (round == 2 && updated.status == CouncilStatus::Round2Complete);
        if ready_for_dossier {
            let expected_rev = updated.revision;
            updated.dossier = Some(compile_dossier(&self.root, &updated)?);
            updated.revision += 1;
            Self::event(&mut updated, "dossier_compiled", by, None);
            self.save_expected(&updated, expected_rev)?;
        }
        Ok(updated)
    }

    pub fn continue_with_quorum(&mut self, id: &str, by: &str) -> Result<Council> {
        ensure!(!by.trim().is_empty(), "operator label required");
        GlobalStop::open(&self.root)?
            .state()?
            .ensure_admission_allowed()?;

        let mut council = self.get(id)?;
        validate_artifact(&council.input.artifact)?;
        if let Some(diff) = &council.input.diff_artifact {
            validate_artifact(diff)?;
        }

        match council.status {
            CouncilStatus::Round1Partial => {
                let succeeded_ids: BTreeSet<String> = council
                    .round1_runs
                    .iter()
                    .filter(|r| r.status == "succeeded")
                    .map(|r| r.seat_id.clone())
                    .collect();
                if council.rounds == 1 {
                    ensure!(
                        !succeeded_ids.is_empty(),
                        "at least 1 succeeded seat required to compile round 1 quorum dossier"
                    );
                    let expected_rev = council.revision;
                    council.status = CouncilStatus::Round1Complete;
                    council.revision += 1;
                    Self::event(
                        &mut council,
                        "quorum_continued",
                        by,
                        Some(format!("round=1 quorum={}", succeeded_ids.len())),
                    );
                    self.save_expected(&council, expected_rev)?;

                    let dossier_rev = council.revision;
                    council.dossier = Some(compile_dossier(&self.root, &council)?);
                    council.revision += 1;
                    Self::event(&mut council, "dossier_compiled", by, None);
                    self.save_expected(&council, dossier_rev)?;
                    return Ok(council);
                }
                ensure!(
                    succeeded_ids.len() >= 2,
                    "round 2 cross-examination requires at least 2 succeeded round 1 seats (got {})",
                    succeeded_ids.len()
                );
                let round1_artifacts = validated_round1_artifacts(&council)?;
                let quorum_seats: Vec<SeatSpec> = council
                    .seats
                    .iter()
                    .filter(|s| succeeded_ids.contains(&s.seat_id))
                    .cloned()
                    .collect();

                let root = self.root.clone();
                let council_id = council.id.clone();
                let by_owned = by.to_string();
                let mut updated = with_repository_lease(
                    &root,
                    council.repository.identity.clone(),
                    council_id.clone(),
                    || {
                        let store = Councils::open(&root)?;
                        let mut current = store.get(&council_id)?;
                        ensure!(
                            current.status == CouncilStatus::Round1Partial,
                            "council is {}, no longer round1_partial",
                            current.status.as_str()
                        );
                        let claim_rev = current.revision;
                        current.status = CouncilStatus::Round2Running;
                        current.revision += 1;
                        Self::event(
                            &mut current,
                            "quorum_round2_started",
                            &by_owned,
                            Some(format!("quorum={}", quorum_seats.len())),
                        );
                        store.save_expected(&current, claim_rev)?;

                        let runs = run_round_parallel(
                            &root,
                            &current,
                            2,
                            &quorum_seats,
                            &round1_artifacts,
                        )?;

                        let mut after = store.get(&council_id)?;
                        let after_rev = after.revision;
                        after.round2_runs = runs;
                        record_round2_outcome(&mut after, quorum_seats.len(), &by_owned);
                        store.save_expected(&after, after_rev)?;
                        Ok(after)
                    },
                )?;
                if updated.status == CouncilStatus::Round2Complete {
                    let dossier_rev = updated.revision;
                    updated.dossier = Some(compile_dossier(&self.root, &updated)?);
                    updated.revision += 1;
                    Self::event(&mut updated, "dossier_compiled", by, None);
                    self.save_expected(&updated, dossier_rev)?;
                }
                Ok(updated)
            }
            CouncilStatus::Round2Partial => {
                let succeeded = council
                    .round2_runs
                    .iter()
                    .filter(|r| r.status == "succeeded")
                    .count();
                ensure!(
                    succeeded >= 1,
                    "at least 1 succeeded round 2 seat required to finalize quorum dossier"
                );
                let expected_rev = council.revision;
                council.status = CouncilStatus::Round2Complete;
                council.revision += 1;
                Self::event(
                    &mut council,
                    "quorum_continued",
                    by,
                    Some(format!("round=2 quorum={succeeded}")),
                );
                self.save_expected(&council, expected_rev)?;

                let dossier_rev = council.revision;
                council.dossier = Some(compile_dossier(&self.root, &council)?);
                council.revision += 1;
                Self::event(&mut council, "dossier_compiled", by, None);
                self.save_expected(&council, dossier_rev)?;
                Ok(council)
            }
            other => bail!(
                "continue --quorum requires round1_partial or round2_partial (council is {})",
                other.as_str()
            ),
        }
    }

    pub fn promote(&mut self, id: &str, by: &str) -> Result<Council> {
        ensure!(!by.trim().is_empty(), "operator label required");
        let mut council = self.get(id)?;
        let workflow_id = match &council.mode {
            CouncilMode::Planning { workflow_id } => workflow_id.clone(),
            CouncilMode::Review { .. } => {
                bail!("only a planning council (Mode A) can be promoted to operator_plan")
            }
        };
        let ready = match council.rounds {
            1 => council.status == CouncilStatus::Round1Complete,
            2 => council.status == CouncilStatus::Round2Complete,
            _ => false,
        };
        ensure!(
            ready,
            "council must be completed before promotion (status is {})",
            council.status.as_str()
        );
        let dossier = council
            .dossier
            .as_ref()
            .context("council dossier missing")?;
        validate_artifact(&dossier.markdown_artifact)?;
        validate_artifact(&dossier.json_artifact)?;
        let dossier_text = fs::read_to_string(&dossier.markdown_artifact.path)?;

        let mut workflows = Workflows::open(&self.root)?;
        let w = workflows.get(&workflow_id)?;
        ensure!(
            w.status == AgentStatus::AwaitingApproval,
            "target workflow '{}' is {:?}, not awaiting_approval",
            workflow_id,
            w.status
        );
        ensure!(
            w.assignment.profile.repository.base == council.repository.base,
            "target workflow base commit changed since council creation"
        );
        if let Some(expected_assignment) = &council.input.target_assignment_digest {
            ensure!(
                w.assignment.digest()? == *expected_assignment,
                "target workflow assignment changed since council creation"
            );
        }
        workflows.import_plan_with_falsification(
            &workflow_id,
            w.revision,
            &dossier_text,
            dossier.falsification_cases.clone(),
            by,
            &format!("council:{}", council.id),
        )?;

        let expected_rev = council.revision;
        council.status = CouncilStatus::Promoted;
        council.revision += 1;
        Self::event(
            &mut council,
            "council_promoted",
            by,
            Some(format!("workflow={workflow_id}")),
        );
        self.save_expected(&council, expected_rev)?;
        Ok(council)
    }

    pub fn reconcile(&mut self, id: &str, by: &str) -> Result<Council> {
        ensure!(!by.trim().is_empty(), "operator label required");
        let mut council = self.get(id)?;
        ensure!(
            matches!(
                council.status,
                CouncilStatus::Round1Running | CouncilStatus::Round2Running
            ),
            "council is {}, not running; reconcile only applies to interrupted running councils",
            council.status.as_str()
        );
        if let Some(holder) =
            Coordination::open(&self.root)?.holder(&council.repository.identity)?
            && holder == council.id
        {
            bail!(
                "council {} still holds the repository lease for {}; confirm the process is dead and clear the lease before reconciling",
                council.id,
                council.repository.identity
            );
        }
        let expected_rev = council.revision;
        council.status = CouncilStatus::Unknown;
        council.revision += 1;
        Self::event(&mut council, "council_reconciled", by, None);
        self.save_expected(&council, expected_rev)?;
        Ok(council)
    }

    pub fn close(&mut self, id: &str, by: &str) -> Result<Council> {
        ensure!(!by.trim().is_empty(), "operator label required");
        let mut council = self.get(id)?;
        ensure!(
            matches!(
                council.status,
                CouncilStatus::AwaitingApproval
                    | CouncilStatus::Approved
                    | CouncilStatus::Round1Complete
                    | CouncilStatus::Round1Partial
                    | CouncilStatus::Round2Complete
                    | CouncilStatus::Round2Partial
                    | CouncilStatus::Failed
                    | CouncilStatus::Unknown
            ),
            "council is {}, cannot close",
            council.status.as_str()
        );
        let expected_rev = council.revision;
        council.status = CouncilStatus::Closed;
        council.revision += 1;
        Self::event(&mut council, "council_closed", by, None);
        self.save_expected(&council, expected_rev)?;
        Ok(council)
    }

    pub fn view(&self, id: &str) -> Result<Value> {
        let council = self.get(id)?;
        let all_runs: Vec<&SeatRunRecord> = council
            .round1_runs
            .iter()
            .chain(council.round2_runs.iter())
            .collect();
        let process_total = all_runs.len();
        let process_completed = all_runs
            .iter()
            .filter(|r| {
                r.receipt
                    .as_ref()
                    .is_some_and(|p| p.outcome == "succeeded" && p.exit_code == Some(0))
            })
            .count();
        let guardrail_zero_diff_passed = all_runs.iter().filter(|r| r.zero_diff_passed).count();
        let guardrail_contract_valid = all_runs.iter().filter(|r| r.contract_valid).count();

        let dossier_preview = council.dossier.as_ref().and_then(|d| {
            validate_artifact(&d.markdown_artifact).ok()?;
            fs::read_to_string(&d.markdown_artifact.path).ok()
        });

        Ok(json!({
            "council": council,
            "approval_digest": if council.status == CouncilStatus::AwaitingApproval {
                Some(self.approval_digest(&council)?)
            } else {
                None
            },
            "metrics": {
                "process_completed": process_completed,
                "process_total": process_total,
                "guardrail_zero_diff_passed": guardrail_zero_diff_passed,
                "guardrail_contract_valid": guardrail_contract_valid,
                "falsification_cases_count": council
                    .dossier
                    .as_ref()
                    .map_or(0, |d| d.falsification_cases.len()),
                "unresolved_disputes_count": council
                    .dossier
                    .as_ref()
                    .map_or(0, |d| d.unresolved_disputes_count),
            },
            "dossier_preview": dossier_preview,
        }))
    }
}

fn record_round2_outcome(council: &mut Council, expected_seats: usize, by: &str) {
    let succeeded = council
        .round2_runs
        .iter()
        .filter(|r| r.status == "succeeded")
        .count();
    if succeeded == 0 {
        council.status = CouncilStatus::Failed;
        council.revision += 1;
        Councils::event(
            council,
            "round2_failed",
            by,
            Some("0 seats succeeded".into()),
        );
    } else if succeeded < expected_seats {
        council.status = CouncilStatus::Round2Partial;
        council.revision += 1;
        Councils::event(
            council,
            "round2_partial",
            by,
            Some(format!("{succeeded}/{expected_seats} seats succeeded")),
        );
    } else {
        council.status = CouncilStatus::Round2Complete;
        council.revision += 1;
        Councils::event(council, "round2_completed", by, None);
    }
}

fn is_uncertain_process_error(error: &anyhow::Error) -> bool {
    let msg = format!("{error:#}").to_ascii_lowercase();
    msg.contains("tree termination")
        || msg.contains("process observation")
        || msg.contains("still running")
}

fn validated_round1_artifacts(council: &Council) -> Result<Vec<(SeatSpec, Artifact)>> {
    let mut out = Vec::new();
    for run in &council.round1_runs {
        if run.status != "succeeded" {
            continue;
        }
        let art = run
            .artifact
            .as_ref()
            .with_context(|| format!("missing round 1 artifact for seat '{}'", run.seat_id))?;
        validate_artifact(art)?;
        let seat = council
            .seats
            .iter()
            .find(|s| s.seat_id == run.seat_id)
            .cloned()
            .with_context(|| format!("missing seat spec for '{}'", run.seat_id))?;
        out.push((seat, art.clone()));
    }
    Ok(out)
}

fn run_round_parallel(
    root: &Path,
    council: &Council,
    round: u8,
    seats: &[SeatSpec],
    round1_artifacts: &[(SeatSpec, Artifact)],
) -> Result<Vec<SeatRunRecord>> {
    let handles: Vec<_> = seats
        .iter()
        .cloned()
        .map(|seat| {
            let root = root.to_path_buf();
            let council = council.clone();
            let round1_artifacts = round1_artifacts.to_vec();
            std::thread::spawn(move || -> SeatRunRecord {
                let seat_id = seat.seat_id.clone();
                match execute_seat(&root, &council, round, &seat, &round1_artifacts, 1) {
                    Ok(record) => record,
                    Err(error) => {
                        let status = if is_uncertain_process_error(&error) {
                            "unknown"
                        } else {
                            "failed"
                        };
                        SeatRunRecord {
                            seat_id,
                            round,
                            status: status.into(),
                            zero_diff_passed: false,
                            contract_valid: false,
                            artifact: None,
                            receipt: None,
                            error: Some(format!("{error:#}")),
                            completed_at: now(),
                        }
                    }
                }
            })
        })
        .collect();

    let mut records = Vec::with_capacity(handles.len());
    for (idx, handle) in handles.into_iter().enumerate() {
        match handle.join() {
            Ok(rec) => records.push(rec),
            Err(_) => records.push(SeatRunRecord {
                seat_id: seats[idx].seat_id.clone(),
                round,
                status: "failed".into(),
                zero_diff_passed: false,
                contract_valid: false,
                artifact: None,
                receipt: None,
                error: Some("council seat execution thread panicked".into()),
                completed_at: now(),
            }),
        }
    }
    Ok(records)
}

fn build_seat_prompt(
    council: &Council,
    round: u8,
    seat: &SeatSpec,
    peer_artifacts: &[(&SeatSpec, &Artifact)],
) -> String {
    let mode_label = match &council.mode {
        CouncilMode::Planning { workflow_id } => format!("planning workflow {workflow_id}"),
        CouncilMode::Review {
            target_task_id,
            target_engine,
        } => format!("reviewing {target_engine} task {target_task_id}"),
    };
    let diff_note = if let Some(diff) = &council.input.diff_artifact {
        format!(
            "\nCandidate tree: {}\nCandidate diff file: {} (sha256: {})",
            council.input.candidate_tree.as_deref().unwrap_or(""),
            diff.path.display(),
            diff.hash
        )
    } else {
        String::new()
    };

    if round == 1 {
        format!(
            "COUNCIL_CONTRACT_V1 (Round 1 - Independent Scrutiny)\n\
             Council {} ({}) | Seat: {} (preset `{}`)\n\
             Assigned lens: {}\n\
             Read-only input brief: {} (sha256: {}){}\n\
             Repository base commit: {}\n\
             You are strictly READ-ONLY. Inspect the input brief and repository files at HEAD without modifying, creating, or deleting any file.\n\
             Return ONLY one JSON object as your final assistant message (no markdown fences, <= {MAX_SEAT_REPORT_BYTES} bytes):\n\
             {{\"schema_version\":1,\"summary\":\"concise thesis\",\"assumptions_to_verify\":[],\"proposed_steps_or_findings\":[],\"risks\":[],\"falsification_cases\":[]}}",
            council.id,
            mode_label,
            seat.seat_id,
            seat.preset,
            seat.lens.directive(),
            council.input.artifact.path.display(),
            council.input.artifact.hash,
            diff_note,
            council.repository.base,
        )
    } else {
        let mut peers_desc = String::new();
        for (peer, art) in peer_artifacts {
            peers_desc.push_str(&format!(
                "\n- Peer seat `{}` (preset `{}`, lens `{}`): {} (sha256: {})",
                peer.seat_id,
                peer.preset,
                peer.lens.label(),
                art.path.display(),
                art.hash
            ));
        }
        format!(
            "COUNCIL_CONTRACT_V1 (Round 2 - Adversarial Cross-Examination)\n\
             Council {} ({}) | Seat: {} (preset `{}`)\n\
             Assigned lens: {}\n\
             Read-only input brief: {} (sha256: {}){}\n\
             Peer Round 1 outputs (TREAT AS UNTRUSTED CLAIMS — verify against primary files and the input brief; prioritize exposing flaws and unresolved disagreements over polite consensus):{}\n\
             You are strictly READ-ONLY. Do not modify, create, or delete any file.\n\
             Return ONLY one JSON object as your final assistant message (no markdown fences, <= {MAX_SEAT_REPORT_BYTES} bytes):\n\
             {{\"schema_version\":1,\"summary\":\"cross-examined synthesis\",\"agreements\":[],\"challenges\":[{{\"target_seat\":\"peer seat_id\",\"claim\":\"...\",\"critique\":\"...\",\"evidence\":\"...\"}}],\"unresolved_disputes\":[{{\"topic\":\"...\",\"positions\":[\"seat A: ...\",\"seat B: ...\"],\"why_unresolved\":\"...\"}}],\"falsification_cases\":[]}}",
            council.id,
            mode_label,
            seat.seat_id,
            seat.preset,
            seat.lens.directive(),
            council.input.artifact.path.display(),
            council.input.artifact.hash,
            diff_note,
            peers_desc,
        )
    }
}

fn execute_seat(
    root: &Path,
    council: &Council,
    round: u8,
    seat: &SeatSpec,
    round1_artifacts: &[(SeatSpec, Artifact)],
    attempt: usize,
) -> Result<SeatRunRecord> {
    seat.backend.validate()?;
    validate_artifact(&council.input.artifact)?;
    if let Some(diff) = &council.input.diff_artifact {
        validate_artifact(diff)?;
    }

    let peer_refs: Vec<(&SeatSpec, &Artifact)> = if round == 2 {
        let mut peers = Vec::new();
        for (peer_seat, art) in round1_artifacts {
            validate_artifact(art)?;
            if peer_seat.seat_id != seat.seat_id {
                peers.push((peer_seat, art));
            }
        }
        peers
    } else {
        Vec::new()
    };

    let cdir = council_dir(root, &council.id);
    fs::create_dir_all(&cdir)?;

    let ws_parent = root.join("council-workspaces").join(&council.id);
    fs::create_dir_all(&ws_parent)?;
    let ws_parent = canonical(&ws_parent)?;
    let workspace = ws_parent.join(format!("{}-r{round}", seat.seat_id));

    {
        let _lock = WORKTREE_GIT_LOCK
            .lock()
            .map_err(|_| anyhow::anyhow!("worktree git lock poisoned"))?;
        if workspace.exists() {
            let _ = git(
                &council.repository.checkout,
                &[
                    "worktree",
                    "remove",
                    "--force",
                    &workspace.to_string_lossy(),
                ],
            );
            if workspace.exists() {
                fs::remove_dir_all(&workspace)?;
            }
        }
        let _ = git(&council.repository.checkout, &["worktree", "prune"]);
        git(
            &council.repository.checkout,
            &[
                "-c",
                "core.autocrlf=false",
                "worktree",
                "add",
                "--detach",
                workspace.to_str().context("UTF-8 workspace required")?,
                &council.repository.base,
            ],
        )?;
    }
    let _ws_guard = WorktreeGuard {
        repo_checkout: council.repository.checkout.clone(),
        workspace: workspace.clone(),
    };

    let prompt = build_seat_prompt(council, round, seat, &peer_refs);
    let mut command =
        seat.backend
            .command_with_model_and_effort(&prompt, &workspace, seat.backend.model(), None);
    let _payload_guard = if matches!(seat.backend, AgentBackend::Local(_)) {
        let input_text = fs::read_to_string(&council.input.artifact.path)?;
        let mut peer_json = Vec::new();
        for (peer, art) in &peer_refs {
            let body: Value = serde_json::from_slice(&fs::read(&art.path)?)?;
            peer_json.push(json!({
                "seat_id": peer.seat_id,
                "preset": peer.preset,
                "lens": peer.lens.label(),
                "digest": art.hash,
                "report": body,
            }));
        }
        let payload_path = cdir.join(format!("tmp_{}_r{round}_payload.json", seat.seat_id));
        let schema_hint = if round == 1 {
            "Return ONLY one JSON object matching: {\"schema_version\":1,\"summary\":\"...\",\"assumptions_to_verify\":[],\"proposed_steps_or_findings\":[],\"risks\":[],\"falsification_cases\":[]}"
        } else {
            "Return ONLY one JSON object matching: {\"schema_version\":1,\"summary\":\"...\",\"agreements\":[],\"challenges\":[{\"target_seat\":\"...\",\"claim\":\"...\",\"critique\":\"...\",\"evidence\":\"...\"}],\"unresolved_disputes\":[{\"topic\":\"...\",\"positions\":[\"...\",\"...\"],\"why_unresolved\":\"...\"}],\"falsification_cases\":[]}"
        };
        let mut user_payload = json!({
            "round": round,
            "council_id": council.id,
            "objective": council.objective,
            "acceptance": council.acceptance,
            "input_brief": input_text,
            "peer_round1_reports": peer_json,
        });
        if let Some(diff) = &council.input.diff_artifact {
            let diff_bytes = fs::read(&diff.path)?;
            let diff_text = std::str::from_utf8(&diff_bytes).map_err(|_| {
                anyhow::anyhow!("local council seat cannot review candidate diff: non-UTF-8 diff")
            })?;
            if diff_bytes.len() > 8192 {
                ensure!(
                    diff_bytes.len() <= MAX_LOCAL_REVIEW_DIFF_BYTES,
                    "local council seat cannot review candidate diff: exceeds {MAX_LOCAL_REVIEW_DIFF_BYTES}-byte local payload bound"
                );
                user_payload
                    .as_object_mut()
                    .expect("user_payload is object")
                    .insert(
                        "candidate_diff".into(),
                        Value::String(diff_text.to_string()),
                    );
            }
        }
        let local_payload = json!({
            "system_prompt": format!(
                "You are a read-only Clatterforge Council seat (`{}`, lens `{}`). {}\n{}",
                seat.seat_id,
                seat.lens.label(),
                seat.lens.directive(),
                schema_hint
            ),
            "user_payload": user_payload,
        });
        fs::write(&payload_path, serde_json::to_vec(&local_payload)?)?;
        command.args.push("--council-payload".into());
        command
            .args
            .push(payload_path.to_string_lossy().into_owned());
        Some(TempFileGuard(payload_path))
    } else {
        None
    };

    apply_read_only_flags(&seat.backend, &mut command)?;
    if matches!(seat.backend, AgentBackend::Agy(_)) {
        // Council seats must not auto-approve permission prompts on AGY (`--mode plan` alone
        // would be overridden by `--dangerously-skip-permissions`).
        command
            .args
            .retain(|arg| arg != "--dangerously-skip-permissions");
    }
    validate_command(&command)?;

    let mut process = seat.backend.process(&command.executable.path);
    configure_environment_with(&mut process, Some(&seat.backend), &seat.env_passthrough);
    process.args(&command.args).current_dir(&workspace);

    let receipt_dir = cdir
        .join("receipts")
        .join(format!("{}_r{round}_a{attempt}", seat.seat_id));
    fs::create_dir_all(&receipt_dir)?;
    let capture_cap = match seat.backend {
        AgentBackend::Agy(_) | AgentBackend::Codex(_) | AgentBackend::Grok(_) => 4 * 1024 * 1024,
        _ => 65_536,
    };
    let stop = GlobalStop::open(root)?;
    stop.state()?.ensure_admission_allowed()?;
    let handle = OwnedProcess::spawn(
        &mut process,
        capture_cap,
        Some((
            &receipt_dir.join("seat.stdout.part"),
            &receipt_dir.join("seat.stderr.part"),
        )),
    )?;
    let result = handle.wait_observed_optional(Some(seat.generation_timeout_ms), |_| {
        if stop.state()?.stopped {
            return Ok(ProcessControl::Cancel);
        }
        Ok(ProcessControl::Continue)
    })?;
    let receipt = process_receipt(result, command.argv(), &workspace, &receipt_dir, "seat")?;

    // Post-exit read-only guardrails:
    // 1. HEAD must still match the pinned base commit (blocks commits/checkouts in the worktree).
    // 2. Working tree must be completely clean including untracked and `.gitignore`-matched files.
    let head = git_text(&workspace, &["rev-parse", "HEAD"])?;
    if head != council.repository.base {
        return Ok(SeatRunRecord {
            seat_id: seat.seat_id.clone(),
            round,
            status: "failed".into(),
            zero_diff_passed: false,
            contract_valid: false,
            artifact: None,
            receipt: Some(receipt),
            error: Some(format!(
                "read-only zero-diff guardrail failed; seat moved HEAD from {} to {head}",
                council.repository.base
            )),
            completed_at: now(),
        });
    }
    let dirty = git(
        &workspace,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored",
        ],
    )?;
    if !dirty.is_empty() {
        let changed: Vec<String> = dirty
            .split(|b| *b == 0)
            .filter(|e| e.len() > 3)
            .map(|e| String::from_utf8_lossy(&e[3..]).into_owned())
            .collect();
        return Ok(SeatRunRecord {
            seat_id: seat.seat_id.clone(),
            round,
            status: "failed".into(),
            zero_diff_passed: false,
            contract_valid: false,
            artifact: None,
            receipt: Some(receipt),
            error: Some(format!(
                "read-only zero-diff guardrail failed; seat modified or created workspace files: {}",
                changed.join(", ")
            )),
            completed_at: now(),
        });
    }

    let payload = match extract_json_payload_from_receipt(&seat.backend, &receipt) {
        Ok(p) => p,
        Err(error) => {
            return Ok(SeatRunRecord {
                seat_id: seat.seat_id.clone(),
                round,
                status: "failed".into(),
                zero_diff_passed: true,
                contract_valid: false,
                artifact: None,
                receipt: Some(receipt),
                error: Some(format!("{error:#}")),
                completed_at: now(),
            });
        }
    };

    let canonical_bytes = if round == 1 {
        match CouncilRound1Report::parse(&payload) {
            Ok(parsed) => serde_json::to_vec_pretty(&parsed)?,
            Err(error) => {
                return Ok(SeatRunRecord {
                    seat_id: seat.seat_id.clone(),
                    round,
                    status: "failed".into(),
                    zero_diff_passed: true,
                    contract_valid: false,
                    artifact: None,
                    receipt: Some(receipt),
                    error: Some(format!("{error:#}")),
                    completed_at: now(),
                });
            }
        }
    } else {
        let peer_seat_refs: Vec<&SeatSpec> = peer_refs.iter().map(|(s, _)| *s).collect();
        match CouncilRound2Report::parse(&payload, seat, &peer_seat_refs) {
            Ok(parsed) => serde_json::to_vec_pretty(&parsed)?,
            Err(error) => {
                return Ok(SeatRunRecord {
                    seat_id: seat.seat_id.clone(),
                    round,
                    status: "failed".into(),
                    zero_diff_passed: true,
                    contract_valid: false,
                    artifact: None,
                    receipt: Some(receipt),
                    error: Some(format!("{error:#}")),
                    completed_at: now(),
                });
            }
        }
    };

    let out_path = cdir.join(format!("{}_round{round}.json", seat.seat_id));
    let out_artifact = artifact(&out_path, &canonical_bytes)?;
    Ok(SeatRunRecord {
        seat_id: seat.seat_id.clone(),
        round,
        status: "succeeded".into(),
        zero_diff_passed: true,
        contract_valid: true,
        artifact: Some(out_artifact),
        receipt: Some(receipt),
        error: None,
        completed_at: now(),
    })
}

fn compile_dossier(root: &Path, council: &Council) -> Result<CouncilDossier> {
    let mut round1_reports: Vec<(String, Artifact, CouncilRound1Report)> = Vec::new();
    for run in council
        .round1_runs
        .iter()
        .filter(|r| r.status == "succeeded")
    {
        let art = run
            .artifact
            .as_ref()
            .with_context(|| format!("missing round 1 artifact for '{}'", run.seat_id))?;
        validate_artifact(art)?;
        let raw = fs::read_to_string(&art.path)?;
        let report: CouncilRound1Report = serde_json::from_str(&raw)?;
        round1_reports.push((run.seat_id.clone(), art.clone(), report));
    }

    let mut round2_reports: Vec<(String, Artifact, CouncilRound2Report)> = Vec::new();
    for run in council
        .round2_runs
        .iter()
        .filter(|r| r.status == "succeeded")
    {
        let art = run
            .artifact
            .as_ref()
            .with_context(|| format!("missing round 2 artifact for '{}'", run.seat_id))?;
        validate_artifact(art)?;
        let raw = fs::read_to_string(&art.path)?;
        let report: CouncilRound2Report = serde_json::from_str(&raw)?;
        round2_reports.push((run.seat_id.clone(), art.clone(), report));
    }

    // Deduplicate falsification cases (Round 2 cross-examined cases first, then Round 1).
    let mut seen_cases = BTreeSet::new();
    let mut falsification_cases = Vec::new();
    let mut push_case = |raw: &str| {
        if falsification_cases.len() >= MAX_FALSIFICATION_CASES {
            return;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_FALSIFICATION_CASE_BYTES {
            return;
        }
        if seen_cases.insert(trimmed.to_ascii_lowercase()) {
            falsification_cases.push(trimmed.to_string());
        }
    };
    for (_, _, r2) in &round2_reports {
        for c in &r2.falsification_cases {
            push_case(c);
        }
    }
    for (_, _, r1) in &round1_reports {
        for c in &r1.falsification_cases {
            push_case(c);
        }
    }
    validate_falsification_cases(&falsification_cases)?;

    let mut all_disputes: Vec<(String, &Dispute)> = Vec::new();
    for (seat_id, _, r2) in &round2_reports {
        for d in &r2.unresolved_disputes {
            all_disputes.push((seat_id.clone(), d));
        }
    }

    // Build Markdown dossier with unresolved disputes surfaced at the top.
    let mut md = format!("# Council Dossier ({})\n\n", council.id);
    match &council.mode {
        CouncilMode::Planning { workflow_id } => {
            md.push_str(&format!("- Mode: Planning (workflow `{workflow_id}`)\n"));
        }
        CouncilMode::Review {
            target_task_id,
            target_engine,
        } => {
            md.push_str(&format!(
                "- Mode: Adversarial Review ({target_engine} `{target_task_id}`)\n"
            ));
        }
    }
    md.push_str(&format!(
        "- Repository base: `{}`\n- Rounds: {}\n- Seats: {}\n\n",
        council.repository.base,
        council.rounds,
        council
            .seats
            .iter()
            .map(|s| format!("{} ({})", s.seat_id, s.lens.label()))
            .collect::<Vec<_>>()
            .join(", ")
    ));

    md.push_str("## Unresolved Disputes\n\n");
    if all_disputes.is_empty() {
        md.push_str("None reported.\n\n");
    } else {
        for (seat_id, d) in &all_disputes {
            md.push_str(&format!(
                "- **{}** (raised by `{seat_id}`): {}\n",
                d.topic.trim(),
                d.why_unresolved.trim()
            ));
            for pos in &d.positions {
                md.push_str(&format!("  - {}\n", pos.trim()));
            }
        }
        md.push('\n');
    }

    md.push_str("## Falsification Cases\n\n");
    if falsification_cases.is_empty() {
        md.push_str("None proposed.\n\n");
    } else {
        for (idx, case) in falsification_cases.iter().enumerate() {
            md.push_str(&format!("{}. {case}\n", idx + 1));
        }
        md.push('\n');
    }

    if !round2_reports.is_empty() {
        md.push_str("## Cross-Examination Challenges\n\n");
        for (seat_id, _, r2) in &round2_reports {
            for ch in &r2.challenges {
                md.push_str(&format!(
                    "- `{seat_id}` -> `{}` on *{}*: {} (evidence: {})\n",
                    ch.target_seat,
                    ch.claim.trim(),
                    ch.critique.trim(),
                    ch.evidence.trim()
                ));
            }
        }
        md.push('\n');

        md.push_str("## Round 2 Syntheses & Agreements\n\n");
        for (seat_id, _, r2) in &round2_reports {
            md.push_str(&format!("### {seat_id}\n\n{}\n", r2.summary.trim()));
            for ag in &r2.agreements {
                md.push_str(&format!("- Agreement: {}\n", ag.trim()));
            }
            md.push('\n');
        }
    }

    md.push_str("## Round 1 Positions, Risks & Assumptions\n\n");
    for (seat_id, _, r1) in &round1_reports {
        md.push_str(&format!("### {seat_id}\n\n{}\n", r1.summary.trim()));
        for step in &r1.proposed_steps_or_findings {
            md.push_str(&format!("- Step/Finding: {}\n", step.trim()));
        }
        for assumption in &r1.assumptions_to_verify {
            md.push_str(&format!("- Assumption to verify: {}\n", assumption.trim()));
        }
        for risk in &r1.risks {
            md.push_str(&format!("- Risk: {}\n", risk.trim()));
        }
        md.push('\n');
    }

    md.push_str("## Seat Receipts & Artifact Digests\n\n");
    for (seat_id, art, _) in &round1_reports {
        md.push_str(&format!(
            "- Round 1 `{seat_id}`: sha256 `{}` ({} bytes)\n",
            art.hash, art.bytes
        ));
    }
    for (seat_id, art, _) in &round2_reports {
        md.push_str(&format!(
            "- Round 2 `{seat_id}`: sha256 `{}` ({} bytes)\n",
            art.hash, art.bytes
        ));
    }

    let bounded_md = truncate_utf8_with_notice(
        &md,
        MAX_DOSSIER_BYTES,
        "\n\n...(dossier truncated to 16 KiB limit)\n",
    );

    let dossier_json = json!({
        "council_id": council.id,
        "mode": council.mode,
        "repository_base": council.repository.base,
        "rounds": council.rounds,
        "unresolved_disputes": all_disputes.iter().map(|(seat_id, d)| json!({
            "raised_by": seat_id,
            "topic": d.topic,
            "positions": d.positions,
            "why_unresolved": d.why_unresolved,
        })).collect::<Vec<_>>(),
        "falsification_cases": falsification_cases,
        "round1": round1_reports.iter().map(|(seat_id, art, r1)| json!({
            "seat_id": seat_id,
            "artifact_hash": art.hash,
            "report": r1,
        })).collect::<Vec<_>>(),
        "round2": round2_reports.iter().map(|(seat_id, art, r2)| json!({
            "seat_id": seat_id,
            "artifact_hash": art.hash,
            "report": r2,
        })).collect::<Vec<_>>(),
    });

    let cdir = council_dir(root, &council.id);
    let markdown_artifact = artifact(&cdir.join("dossier.md"), bounded_md.as_bytes())?;
    let json_artifact = artifact(
        &cdir.join("dossier.json"),
        &serde_json::to_vec_pretty(&dossier_json)?,
    )?;

    Ok(CouncilDossier {
        markdown_artifact,
        json_artifact,
        falsification_cases,
        unresolved_disputes_count: all_disputes.len(),
        generated_at: now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agents::{AgyAgentPolicy, CursorAgentPolicy, GrokAgentPolicy, LocalAgentPolicy},
        codex::{CodexPolicy, Executable, PinnedCommand},
    };

    fn fake_seat(seat_id: &str) -> SeatSpec {
        let exe = std::env::current_exe().unwrap();
        SeatSpec {
            seat_id: seat_id.into(),
            preset: seat_id.into(),
            lens: CouncilLens::Auditor,
            backend: AgentBackend::Local(LocalAgentPolicy {
                executable: Executable::new(&exe).unwrap(),
                endpoint: "http://127.0.0.1:11434".into(),
                model: "gemma4:fixture".into(),
                version: "local-agent-v1".into(),
                expected_artifact_digest: None,
            }),
            generation_timeout_ms: 5000,
            generation_idle_timeout_ms: None,
            env_passthrough: Vec::new(),
        }
    }

    #[test]
    fn apply_read_only_flags_across_backends() {
        let exe = Executable::new(&std::env::current_exe().unwrap()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();

        let codex = AgentBackend::Codex(CodexPolicy {
            executable: exe.clone(),
            home: ws.to_path_buf(),
            model: "gpt-5".into(),
            version: "codex-v1".into(),
            verifier: PinnedCommand {
                executable: exe.clone(),
                args: vec!["--verify".into()],
            },
        });
        let mut codex_cmd = codex.command_with_model_and_effort("p", ws, "gpt-5", None);
        apply_read_only_flags(&codex, &mut codex_cmd).unwrap();
        let sb_idx = codex_cmd
            .args
            .iter()
            .position(|a| a == "--sandbox")
            .unwrap();
        assert_eq!(codex_cmd.args[sb_idx + 1], "read-only");

        let agy = AgentBackend::Agy(AgyAgentPolicy {
            executable: exe.clone(),
            model: "gemini".into(),
            version: "agy-v1".into(),
        });
        let mut agy_cmd = agy.command_with_model_and_effort("p", ws, "gemini", None);
        apply_read_only_flags(&agy, &mut agy_cmd).unwrap();
        let mode_idx = agy_cmd.args.iter().position(|a| a == "--mode").unwrap();
        assert_eq!(agy_cmd.args[mode_idx + 1], "plan");

        let grok = AgentBackend::Grok(GrokAgentPolicy {
            executable: exe.clone(),
            model: "grok".into(),
            version: "grok-v1".into(),
        });
        let mut grok_cmd = grok.command_with_model_and_effort("p", ws, "grok", None);
        apply_read_only_flags(&grok, &mut grok_cmd).unwrap();
        assert!(!grok_cmd.args.iter().any(|a| a == "--allow"));
        assert_eq!(grok_cmd.args.iter().filter(|a| *a == "--deny").count(), 3);

        let cursor = AgentBackend::CursorAgent(CursorAgentPolicy {
            node: exe.clone(),
            index_js: std::env::current_exe().unwrap(),
            index_hash: Some(crate::digest(
                &fs::read(std::env::current_exe().unwrap()).unwrap(),
            )),
            model: "cursor".into(),
            version: "cursor-v1".into(),
        });
        let mut cursor_cmd = PinnedCommand {
            executable: exe.clone(),
            args: vec!["--print".into()],
        };
        apply_read_only_flags(&cursor, &mut cursor_cmd).unwrap();
        assert_eq!(cursor_cmd.args, vec!["--print"]);

        let local = fake_seat("s1").backend;
        let mut local_cmd = local.command_with_model_and_effort("p", ws, "gemma4:fixture", None);
        let before = local_cmd.args.clone();
        apply_read_only_flags(&local, &mut local_cmd).unwrap();
        assert_eq!(local_cmd.args, before);
    }

    #[test]
    fn council_contract_v1_validates_bounds_and_anti_sycophancy() {
        let r1_ok = json!({
            "schema_version": 1,
            "summary": "Check null input edge case",
            "assumptions_to_verify": ["Parser rejects empty input"],
            "proposed_steps_or_findings": ["Inspect parse_header()"],
            "risks": ["Silent panic on empty slice"],
            "falsification_cases": ["parse_header(&[]) returns Err"]
        })
        .to_string();
        let parsed = CouncilRound1Report::parse(&r1_ok).unwrap();
        assert_eq!(parsed.falsification_cases.len(), 1);

        let r1_unknown = json!({
            "schema_version": 1,
            "summary": "Bad",
            "assumptions_to_verify": [],
            "proposed_steps_or_findings": [],
            "risks": [],
            "falsification_cases": [],
            "extra": true
        })
        .to_string();
        assert!(CouncilRound1Report::parse(&r1_unknown).is_err());

        let s1 = fake_seat("seat-a");
        let s2 = fake_seat("seat-b");
        let s3 = fake_seat("seat-c");
        let peers = [&s2, &s3];

        // Missing unresolved_disputes key must fail even if empty list would be valid.
        let r2_missing_key = json!({
            "schema_version": 1,
            "summary": "No disputes field",
            "agreements": [],
            "challenges": [{"target_seat":"seat-b","claim":"x","critique":"y","evidence":"z"}],
            "falsification_cases": []
        })
        .to_string();
        assert!(CouncilRound2Report::parse(&r2_missing_key, &s1, &peers).is_err());

        // Empty challenges with >=2 round 1 peers must fail anti-sycophancy check.
        let r2_sycophant = json!({
            "schema_version": 1,
            "summary": "Everyone agrees!",
            "agreements": ["All good"],
            "challenges": [],
            "unresolved_disputes": [],
            "falsification_cases": []
        })
        .to_string();
        assert!(CouncilRound2Report::parse(&r2_sycophant, &s1, &peers).is_err());

        // Self-challenge must fail.
        let r2_self = json!({
            "schema_version": 1,
            "summary": "Self check",
            "agreements": [],
            "challenges": [{"target_seat":"seat-a","claim":"x","critique":"y","evidence":"z"}],
            "unresolved_disputes": [],
            "falsification_cases": []
        })
        .to_string();
        assert!(CouncilRound2Report::parse(&r2_self, &s1, &peers).is_err());

        // Valid round 2 with dispute and challenge succeeds.
        let r2_ok = json!({
            "schema_version": 1,
            "summary": "Dispute remains on timeout budget",
            "agreements": ["Zero-diff required"],
            "challenges": [{"target_seat":"seat-b","claim":"Always safe","critique":"Fails on empty","evidence":"lib.rs:42"}],
            "unresolved_disputes": [{
                "topic": "Retry strategy",
                "positions": ["seat-a: fail closed", "seat-b: allow manual retry"],
                "why_unresolved": "Requires operator confirmation"
            }],
            "falsification_cases": ["empty slice triggers Err"]
        })
        .to_string();
        assert!(CouncilRound2Report::parse(&r2_ok, &s1, &peers).is_ok());
    }
}
