//! Pre-approval objective decomposition, host graph validation, and human review checklists (#113, #87).
//!
//! Converts an open-ended user objective into a bounded, host-validated `TaskGraph` DAG of
//! smaller worker-verifiable task specs before approval, splitting non-automatable human checks
//! into `human_review_checklist`.

use crate::{
    agent_preset::AgentPreset,
    agentlet::{
        Capability, configure_environment_with, extract_json_payload_from_receipt, validate_command,
    },
    agents::{AgentBackend, AgentStatus, ModelTier, apply_read_only_flags},
    context_alloc::{
        ContextAllocation, ContextAllocationInput, allocate_context, resolve_model_window,
    },
    now,
    orchestration::{extract_single_json_object, validate_path},
    process::{OwnedProcess, ProcessControl},
    repo_index,
    repository::{Repository, git, git_text},
    runner::{artifact, process_receipt},
    stop::GlobalStop,
    store::{Artifact, ProcessReceipt},
    workflow::{Profile, Worker, Workflow},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read as _,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub const TASK_GRAPH_SCHEMA_VERSION: u32 = 1;
pub const MAX_GRAPH_NODES: usize = 16;
pub const MAX_NODE_ID_BYTES: usize = 64;
pub const MAX_NODE_TITLE_BYTES: usize = 256;
pub const MAX_NODE_OBJECTIVE_BYTES: usize = 2048;
pub const MAX_NODE_ACCEPTANCE_BYTES: usize = 2048;
pub const MAX_HUMAN_CHECKLIST_ITEMS: usize = 16;
pub const MAX_HUMAN_CHECKLIST_ITEM_BYTES: usize = 512;
pub const DEFAULT_DECOMPOSE_ATTEMPTS: usize = 3;
pub const MAX_DECOMPOSE_ATTEMPTS: usize = 5;
const MAX_TASK_GRAPH_JSON_BYTES: usize = 64 * 1024;
const MAX_DECOMPOSE_PACK_EXCERPT_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HumanChecklistItem {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskNode {
    pub id: String,
    pub title: String,
    pub objective: String,
    pub acceptance: String,
    pub allowed_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_tier: Option<ModelTier>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskGraph {
    pub schema_version: u32,
    pub nodes: Vec<TaskNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub human_review_checklist: Vec<HumanChecklistItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

impl TaskGraph {
    pub fn digest(&self) -> Result<String> {
        Ok(crate::digest(&serde_json::to_vec(self)?))
    }

    /// Computes a deterministic topological ordering using Kahn's algorithm, preferring original
    /// declaration order whenever multiple zero-indegree nodes are ready.
    pub fn topological_order(&self) -> Result<Vec<&TaskNode>> {
        let mut by_id: BTreeMap<&str, usize> = BTreeMap::new();
        for (idx, node) in self.nodes.iter().enumerate() {
            ensure!(
                by_id.insert(node.id.as_str(), idx).is_none(),
                "duplicate node id '{}'",
                node.id
            );
        }

        let n = self.nodes.len();
        let mut indegree = vec![0usize; n];
        let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (idx, node) in self.nodes.iter().enumerate() {
            let mut seen_deps = BTreeSet::new();
            for dep in &node.depends_on {
                let &dep_idx = by_id.get(dep.as_str()).with_context(|| {
                    format!("node '{}' depends on unknown node '{}'", node.id, dep)
                })?;
                ensure!(dep_idx != idx, "node '{}' cannot depend on itself", node.id);
                if seen_deps.insert(dep_idx) {
                    indegree[idx] += 1;
                    dependents[dep_idx].push(idx);
                }
            }
        }

        // Maintain ascending declaration index order for determinism.
        let mut ready: BTreeSet<usize> = BTreeSet::new();
        for (idx, &deg) in indegree.iter().enumerate() {
            if deg == 0 {
                ready.insert(idx);
            }
        }

        let mut ordered = Vec::with_capacity(n);
        let mut visited = vec![false; n];
        while let Some(idx) = ready.pop_first() {
            visited[idx] = true;
            ordered.push(&self.nodes[idx]);
            for &next in &dependents[idx] {
                indegree[next] -= 1;
                if indegree[next] == 0 {
                    ready.insert(next);
                }
            }
        }

        if ordered.len() != n {
            let cyclic: Vec<&str> = self
                .nodes
                .iter()
                .enumerate()
                .filter(|(i, _)| !visited[*i])
                .map(|(_, node)| node.id.as_str())
                .collect();
            bail!(
                "task graph contains dependency cycle involving: {}",
                cyclic.join(", ")
            );
        }

        Ok(ordered)
    }

    pub fn render_markdown(&self) -> String {
        let mut out = String::from("# Task Graph Plan\n");
        if let Some(summary) = self
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push('\n');
            out.push_str(summary);
            out.push('\n');
        }
        let ordered = self
            .topological_order()
            .unwrap_or_else(|_| self.nodes.iter().collect());
        out.push_str("\n## Ordered Tasks\n");
        for (idx, node) in ordered.iter().enumerate() {
            let deps = if node.depends_on.is_empty() {
                "none".to_string()
            } else {
                node.depends_on.join(", ")
            };
            let tier = node
                .target_tier
                .map(|t| t.as_str().to_string())
                .unwrap_or_else(|| "auto".into());
            out.push_str(&format!(
                "\n{}. `{}` — **{}** (depends: {}; tier: {}; editable: `{}`)\n   - Objective: {}\n   - Acceptance: {}\n",
                idx + 1,
                node.id,
                node.title.trim(),
                deps,
                tier,
                node.allowed_files.join("`, `"),
                node.objective.trim(),
                node.acceptance.trim(),
            ));
        }
        out
    }
}

/// Detects acceptance-criteria phrases that workers/verifiers cannot verify locally (#87)
/// and returns actionable warnings steering them toward tests/source/Git checks or
/// `human_review_checklist`.
pub fn flag_unverifiable_acceptance(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    let rules: &[(&[&str], &str)] = &[
        (
            &["screenshot", "screenshots"],
            "Requests screenshots, which headless workers cannot capture; move visual verification to human_review_checklist.",
        ),
        (
            &[
                "phone width",
                "mobile width",
                "mobile viewport",
                "rendered page",
                "visual check",
                "visually check",
                "visually confirm",
                "visually verify",
                "visually inspect",
                "open in browser",
                "look at the ui",
            ],
            "Requests rendered/visual browser inspection; replace worker acceptance with source/unit/DOM assertions and put visual checks in human_review_checklist.",
        ),
        (
            &[
                "wait for approval",
                "propose files first",
                "ask before editing",
                "confirm before changing",
            ],
            "Asks the worker to pause for approval mid-run; Clatterforge enforces approval up front before dispatch, so state concrete post-edit checks instead.",
        ),
    ];

    let mut warnings = Vec::new();
    for (needles, guidance) in rules {
        if needles.iter().any(|needle| lower.contains(needle)) {
            warnings.push((*guidance).to_string());
        }
    }
    warnings
}

pub fn validate_human_checklist(items: &[HumanChecklistItem]) -> Result<()> {
    ensure!(
        items.len() <= MAX_HUMAN_CHECKLIST_ITEMS,
        "human_review_checklist may contain at most {MAX_HUMAN_CHECKLIST_ITEMS} items"
    );
    for item in items {
        let label = item.label.trim();
        ensure!(
            !label.is_empty()
                && label.len() <= MAX_HUMAN_CHECKLIST_ITEM_BYTES
                && !label.contains('\0'),
            "each human_review_checklist item must be 1..={MAX_HUMAN_CHECKLIST_ITEM_BYTES} bytes without NUL"
        );
        if let Some(cat) = &item.category {
            ensure!(
                !cat.trim().is_empty() && cat.len() <= 64 && !cat.contains('\0'),
                "human checklist category must be 1..=64 bytes"
            );
        }
        if let Some(src) = &item.source {
            ensure!(
                !src.trim().is_empty() && src.len() <= 64 && !src.contains('\0'),
                "human checklist source must be 1..=64 bytes"
            );
        }
    }
    Ok(())
}

pub fn merge_human_checklist(
    target: &mut Vec<HumanChecklistItem>,
    incoming: &[HumanChecklistItem],
) -> Result<()> {
    for item in incoming {
        let label = item.label.trim();
        if label.is_empty() {
            continue;
        }
        if target
            .iter()
            .any(|existing| existing.label.trim().eq_ignore_ascii_case(label))
        {
            continue;
        }
        ensure!(
            target.len() < MAX_HUMAN_CHECKLIST_ITEMS,
            "merged human_review_checklist exceeds {MAX_HUMAN_CHECKLIST_ITEMS} items"
        );
        target.push(HumanChecklistItem {
            label: label.to_string(),
            category: item.category.clone(),
            source: item.source.clone(),
        });
    }
    validate_human_checklist(target)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphValidationIssue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeSizingSummary {
    pub node_id: String,
    pub worker: String,
    pub model: String,
    pub fits: bool,
    pub used_input_tokens: u64,
    pub available_input_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overflow_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphValidationReport {
    pub valid: bool,
    pub topological_order: Vec<String>,
    pub issues: Vec<GraphValidationIssue>,
    pub sizing: Vec<NodeSizingSummary>,
}

impl GraphValidationReport {
    pub fn format_errors(&self) -> String {
        self.issues
            .iter()
            .map(|issue| match &issue.node_id {
                Some(id) => format!("[{}:{}] {}", issue.code, id, issue.message),
                None => format!("[{}] {}", issue.code, issue.message),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn push_issue(
    issues: &mut Vec<GraphValidationIssue>,
    node_id: Option<&str>,
    code: &str,
    message: impl Into<String>,
) {
    issues.push(GraphValidationIssue {
        node_id: node_id.map(str::to_string),
        code: code.to_string(),
        message: message.into(),
    });
}

fn is_valid_node_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_NODE_ID_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub fn matching_implementers<'a>(profile: &'a Profile, node: &TaskNode) -> Vec<&'a Worker> {
    profile
        .workers
        .iter()
        .filter(|worker| {
            let is_review = worker
                .preset
                .agentlet
                .as_ref()
                .is_some_and(|a| a.capability == Capability::Review);
            if is_review {
                return false;
            }
            if let Some(req_worker) = &node.worker
                && worker.preset.name != *req_worker
            {
                return false;
            }
            let covers_editable = node.allowed_files.iter().all(|f| {
                worker
                    .preset
                    .allowed_files
                    .iter()
                    .any(|allowed| allowed == f)
            });
            let touches_protected = node.allowed_files.iter().any(|f| {
                worker
                    .preset
                    .verification_files
                    .iter()
                    .any(|v| v.eq_ignore_ascii_case(f))
            });
            covers_editable && !touches_protected
        })
        .collect()
}

/// Deterministically validates a `TaskGraph` against the workflow profile's step budget,
/// approved worker file scopes, protected files, DAG acyclicity, verifiable acceptance rules,
/// and routed model context budgets.
pub fn validate_task_graph(
    graph: &TaskGraph,
    profile: &Profile,
    repo_checkout: &Path,
    ranked_paths: &[String],
) -> GraphValidationReport {
    let mut issues = Vec::new();
    let mut sizing = Vec::new();

    if graph.schema_version != TASK_GRAPH_SCHEMA_VERSION {
        push_issue(
            &mut issues,
            None,
            "invalid_schema_version",
            format!(
                "schema_version must be {TASK_GRAPH_SCHEMA_VERSION}, got {}",
                graph.schema_version
            ),
        );
    }

    if graph.nodes.is_empty() || graph.nodes.len() > MAX_GRAPH_NODES {
        push_issue(
            &mut issues,
            None,
            "node_count",
            format!(
                "task graph must contain 1..={MAX_GRAPH_NODES} nodes (got {})",
                graph.nodes.len()
            ),
        );
    }

    let required_gates = profile
        .workers
        .iter()
        .filter(|w| {
            w.preset
                .agentlet
                .as_ref()
                .is_some_and(|a| a.completion_gate)
        })
        .count();
    if graph.nodes.len() + required_gates > profile.max_steps {
        push_issue(
            &mut issues,
            None,
            "exceeds_max_steps",
            format!(
                "task graph has {} node(s) plus {} mandatory gate(s), exceeding profile max_steps ({})",
                graph.nodes.len(),
                required_gates,
                profile.max_steps
            ),
        );
    }

    if let Err(err) = validate_human_checklist(&graph.human_review_checklist) {
        push_issue(&mut issues, None, "invalid_checklist", format!("{err:#}"));
    }

    if let Some(summary) = &graph.summary
        && (summary.len() > 2048 || summary.contains('\0'))
    {
        push_issue(
            &mut issues,
            None,
            "invalid_summary",
            "summary must be at most 2048 bytes without NUL",
        );
    }

    let mut seen_ids = BTreeSet::new();
    for node in &graph.nodes {
        if !is_valid_node_id(&node.id) {
            push_issue(
                &mut issues,
                Some(&node.id),
                "invalid_node_id",
                "node id must be 1..=64 lowercase ASCII letters, digits, '-' or '_'",
            );
        }
        if !seen_ids.insert(node.id.clone()) {
            push_issue(
                &mut issues,
                Some(&node.id),
                "duplicate_node_id",
                format!("duplicate node id '{}'", node.id),
            );
        }
        if node.title.trim().is_empty()
            || node.title.len() > MAX_NODE_TITLE_BYTES
            || node.title.contains('\0')
        {
            push_issue(
                &mut issues,
                Some(&node.id),
                "invalid_title",
                format!("title must be 1..={MAX_NODE_TITLE_BYTES} bytes"),
            );
        }
        if node.objective.trim().is_empty()
            || node.objective.len() > MAX_NODE_OBJECTIVE_BYTES
            || node.objective.contains('\0')
        {
            push_issue(
                &mut issues,
                Some(&node.id),
                "invalid_objective",
                format!("objective must be 1..={MAX_NODE_OBJECTIVE_BYTES} bytes"),
            );
        }
        let acc = node.acceptance.trim();
        if acc.len() < 4 || acc.len() > MAX_NODE_ACCEPTANCE_BYTES || acc.contains('\0') {
            push_issue(
                &mut issues,
                Some(&node.id),
                "invalid_acceptance",
                format!(
                    "acceptance must be an executable/checkable condition (4..={MAX_NODE_ACCEPTANCE_BYTES} bytes)"
                ),
            );
        } else {
            let acc_warnings = flag_unverifiable_acceptance(acc);
            if !acc_warnings.is_empty() {
                push_issue(
                    &mut issues,
                    Some(&node.id),
                    "unverifiable_acceptance",
                    acc_warnings.join(" "),
                );
            }
        }

        if node.allowed_files.is_empty() {
            push_issue(
                &mut issues,
                Some(&node.id),
                "empty_allowed_files",
                "each task node must list at least one editable file in allowed_files",
            );
        }

        let mut seen_allowed = BTreeSet::new();
        for f in &node.allowed_files {
            if let Err(err) = validate_path(f) {
                push_issue(
                    &mut issues,
                    Some(&node.id),
                    "invalid_path",
                    format!("allowed_files entry '{f}' is invalid: {err:#}"),
                );
            }
            if !seen_allowed.insert(f.clone()) {
                push_issue(
                    &mut issues,
                    Some(&node.id),
                    "duplicate_path",
                    format!("duplicate allowed_files entry '{f}'"),
                );
            }
        }
        for f in &node.context_files {
            if let Err(err) = validate_path(f) {
                push_issue(
                    &mut issues,
                    Some(&node.id),
                    "invalid_path",
                    format!("context_files entry '{f}' is invalid: {err:#}"),
                );
            }
        }

        if let Some(req_worker) = &node.worker {
            match profile
                .workers
                .iter()
                .find(|w| w.preset.name == *req_worker)
            {
                None => push_issue(
                    &mut issues,
                    Some(&node.id),
                    "unknown_worker",
                    format!("worker '{req_worker}' is not in workflow profile"),
                ),
                Some(w)
                    if w.preset
                        .agentlet
                        .as_ref()
                        .is_some_and(|a| a.capability == Capability::Review) =>
                {
                    push_issue(
                        &mut issues,
                        Some(&node.id),
                        "review_worker_not_editable",
                        format!("worker '{req_worker}' is a read-only review specialist"),
                    );
                }
                _ => {}
            }
        }

        let matches = matching_implementers(profile, node);
        if matches.is_empty() && !node.allowed_files.is_empty() {
            push_issue(
                &mut issues,
                Some(&node.id),
                "out_of_scope",
                format!(
                    "no approved non-review worker covers allowed_files {:?} without touching protected verification files",
                    node.allowed_files
                ),
            );
        } else if !matches.is_empty() {
            // Check context allocation against the requested tier/worker (or across all matching
            // workers/models if unspecified).
            let mut candidates: Vec<(&Worker, String, ContextAllocation)> = Vec::new();
            let mut eval_error: Option<String> = None;
            let mut matched_tier_model = false;

            for worker in &matches {
                let models = worker.preset.effective_allowed_models();
                let model_list = if models.is_empty() {
                    vec![worker.preset.backend.model().to_string()]
                } else {
                    models
                };
                for model in model_list {
                    if let Some(req_tier) = node.target_tier {
                        let model_matches_tier =
                            ModelTier::infer(worker.preset.backend.target(), &model) == req_tier
                                || (worker.preset.effective_allowed_models().is_empty()
                                    && worker.preset.tier == Some(req_tier));
                        if !model_matches_tier {
                            continue;
                        }
                    }
                    matched_tier_model = true;
                    match allocate_context(ContextAllocationInput {
                        workspace: repo_checkout,
                        preset: &worker.preset,
                        model: &model,
                        inference_config: Some(&profile.inference),
                        objective: &node.objective,
                        acceptance: &node.acceptance,
                        editable_files: &node.allowed_files,
                        explicit_context_files: &node.context_files,
                        verification_files: &worker.preset.verification_files,
                        candidate_scope: &worker.preset.allowed_files,
                        ranked_paths,
                        allow_http_tokenize: false,
                    }) {
                        Ok(alloc) => candidates.push((worker, model, alloc)),
                        Err(err) => eval_error = Some(format!("{err:#}")),
                    }
                }
            }

            // If a specific `target_tier` yielded zero matching models across workers, record
            // tier_unavailable cleanly without masking context allocation errors.
            if node.target_tier.is_some() && !matched_tier_model {
                for worker in &matches {
                    let model = worker.preset.backend.model().to_string();
                    if let Ok(alloc) = allocate_context(ContextAllocationInput {
                        workspace: repo_checkout,
                        preset: &worker.preset,
                        model: &model,
                        inference_config: Some(&profile.inference),
                        objective: &node.objective,
                        acceptance: &node.acceptance,
                        editable_files: &node.allowed_files,
                        explicit_context_files: &node.context_files,
                        verification_files: &worker.preset.verification_files,
                        candidate_scope: &worker.preset.allowed_files,
                        ranked_paths,
                        allow_http_tokenize: false,
                    }) {
                        candidates.push((worker, model, alloc));
                    }
                }
                push_issue(
                    &mut issues,
                    Some(&node.id),
                    "tier_unavailable",
                    format!(
                        "no matched worker exposes tier '{:?}'",
                        node.target_tier.unwrap()
                    ),
                );
            }

            if let Some(fitting) = candidates.iter().find(|(_, _, alloc)| alloc.fits) {
                sizing.push(NodeSizingSummary {
                    node_id: node.id.clone(),
                    worker: fitting.0.preset.name.clone(),
                    model: fitting.1.clone(),
                    fits: true,
                    used_input_tokens: fitting.2.used_input_tokens,
                    available_input_tokens: fitting.2.available_input_tokens,
                    overflow_reason: None,
                });
            } else if let Some(first) = candidates.first() {
                let reason = first.2.overflow_reason.clone().unwrap_or_else(|| {
                    "required editable files exceed routed model context limit".into()
                });
                sizing.push(NodeSizingSummary {
                    node_id: node.id.clone(),
                    worker: first.0.preset.name.clone(),
                    model: first.1.clone(),
                    fits: false,
                    used_input_tokens: first.2.used_input_tokens,
                    available_input_tokens: first.2.available_input_tokens,
                    overflow_reason: Some(reason.clone()),
                });
                push_issue(
                    &mut issues,
                    Some(&node.id),
                    "context_overflow",
                    format!(
                        "{reason}. Split this node's allowed_files across smaller tasks or target a larger-window tier."
                    ),
                );
            } else if let Some(err) = eval_error {
                push_issue(&mut issues, Some(&node.id), "context_error", err);
            }
        }
    }

    let topo = match graph.topological_order() {
        Ok(ordered) => ordered.into_iter().map(|n| n.id.clone()).collect(),
        Err(err) => {
            push_issue(&mut issues, None, "dependency_cycle", format!("{err:#}"));
            Vec::new()
        }
    };

    GraphValidationReport {
        valid: issues.is_empty(),
        topological_order: topo,
        issues,
        sizing,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecomposeAttemptRecord {
    pub attempt: usize,
    pub started_at: u64,
    pub ended_at: u64,
    pub model: String,
    pub artifact: Artifact,
    pub receipt_outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation: Option<GraphValidationReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum DecomposeOutcome {
    Validated {
        graph: TaskGraph,
        report: GraphValidationReport,
        attempts: Vec<DecomposeAttemptRecord>,
    },
    Failed {
        attempts: Vec<DecomposeAttemptRecord>,
        error: String,
    },
}

struct WorktreeGuard {
    repo_checkout: PathBuf,
    worktree: PathBuf,
}

impl Drop for WorktreeGuard {
    fn drop(&mut self) {
        if self.worktree.exists() {
            let _ = git(
                &self.repo_checkout,
                &[
                    "worktree",
                    "remove",
                    "--force",
                    &self.worktree.to_string_lossy(),
                ],
            );
            let _ = fs::remove_dir_all(&self.worktree);
        }
    }
}

fn ensure_read_only_worktree(worktree: &Path, expected_base: &str) -> Result<()> {
    let head = git_text(worktree, &["rev-parse", "HEAD"])?;
    ensure!(
        head.trim() == expected_base,
        "decomposer modified HEAD in worktree (expected {}, got {})",
        expected_base,
        head.trim()
    );
    let dirty = git_text(worktree, &["status", "--porcelain", "--ignored"])?;
    ensure!(
        dirty.trim().is_empty(),
        "decomposer violated read-only invariant by modifying/creating worktree files:\n{dirty}"
    );
    Ok(())
}

fn bounded_context_excerpt(checkout: &Path, rel: &str, max_bytes: usize) -> Option<String> {
    let checkout_canon = crate::repository::canonical(checkout).ok()?;
    let path = crate::orchestration::safe_file(&checkout_canon, rel).ok()?;
    let meta = fs::metadata(&path).ok()?;
    if meta.len() > crate::context_alloc::MAX_LOCAL_FILE_READ_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(crate::context_alloc::MAX_LOCAL_FILE_READ_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > crate::context_alloc::MAX_LOCAL_FILE_READ_BYTES {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let (excerpt, _, _) = crate::context_alloc::excerpt_text_to_bytes(text, max_bytes);
    Some(excerpt)
}

fn build_decompose_prompt(
    workflow: &Workflow,
    ranked_paths: &[String],
    attempt: usize,
    max_attempts: usize,
    previous_feedback: Option<&str>,
) -> String {
    let profile = &workflow.assignment.profile;
    let workers_summary: Vec<serde_json::Value> = profile
        .workers
        .iter()
        .filter(|w| {
            w.preset
                .agentlet
                .as_ref()
                .is_none_or(|a| a.capability != Capability::Review)
        })
        .map(|w| {
            let model = w.preset.backend.model();
            let window = resolve_model_window(&w.preset, model, Some(&profile.inference));
            json!({
                "worker": w.preset.name,
                "purpose": w.purpose,
                "allowed_files": w.preset.allowed_files,
                "protected_verification_files": w.preset.verification_files,
                "tier": w.preset.effective_tier().as_str(),
                "allowed_models": w.preset.effective_allowed_models(),
                "context_limit_tokens": window.context_limit,
                "output_limit_tokens": window.output_limit,
            })
        })
        .collect();

    let mut excerpts = serde_json::Map::new();
    let mut used = 0usize;
    for path in ranked_paths.iter().take(6) {
        if used >= MAX_DECOMPOSE_PACK_EXCERPT_BYTES {
            break;
        }
        let budget = (MAX_DECOMPOSE_PACK_EXCERPT_BYTES - used).min(2048);
        if let Some(snippet) = bounded_context_excerpt(&profile.repository.checkout, path, budget) {
            used += snippet.len();
            excerpts.insert(path.clone(), json!(snippet));
        }
    }

    let mut prompt = format!(
        "TASK_GRAPH_CONTRACT_V1\n\
         You are a read-only planning decomposer inside Clatterforge (attempt {attempt}/{max_attempts}).\n\
         Break the user's objective into 1..={max_steps} small, concrete, dependency-ordered task nodes inside the approved worker scopes.\n\
         Constraints:\n\
         - Schema version MUST be {schema_ver}.\n\
         - Each node MUST have: id (lowercase [a-z0-9_-]), title, objective, acceptance, allowed_files (subset of an approved worker's allowed_files, NEVER overlapping protected_verification_files), optional context_files, optional depends_on (acyclic), optional worker, optional target_tier (local|fast|standard|frontier).\n\
         - Each node's acceptance MUST be locally verifiable via code/tests/verifier output. Move screenshots, phone-width visual checks, or 'wait for approval' items into human_review_checklist.\n\
         - Respect each worker's context_limit_tokens: split large scopes rather than putting too many/large files in one small-window node.\n\
         - Do NOT edit, create, or delete any files in the workspace.\n\n\
         Workflow objective:\n{}\n\nWorkflow acceptance:\n{}\n\nApproved non-review workers:\n{}\n\nRanked repository paths:\n{}\n\nKey file excerpts:\n{}\n\n\
         Return ONLY one valid JSON object matching:\n\
         {{\"schema_version\":1,\"summary\":\"...\",\"nodes\":[{{\"id\":\"step-1\",\"title\":\"...\",\"objective\":\"...\",\"acceptance\":\"...\",\"allowed_files\":[\"...\"],\"context_files\":[],\"depends_on\":[],\"worker\":null,\"target_tier\":\"local\"}}],\"human_review_checklist\":[{{\"label\":\"...\",\"category\":\"visual\"}}]}}",
        workflow.assignment.objective.trim(),
        workflow.assignment.acceptance.trim(),
        serde_json::to_string_pretty(&workers_summary).unwrap_or_default(),
        ranked_paths.join(", "),
        serde_json::to_string(&excerpts).unwrap_or_default(),
        max_steps = profile.max_steps.min(MAX_GRAPH_NODES),
        schema_ver = TASK_GRAPH_SCHEMA_VERSION,
    );

    if let Some(feedback) = previous_feedback {
        prompt.push_str("\n\nPREVIOUS ATTEMPT FAILED HOST VALIDATION — FIX EVERY ISSUE BELOW:\n");
        prompt.push_str(feedback);
    }

    if prompt.len() > 24_000 {
        let mut end = 24_000;
        while end > 0 && !prompt.is_char_boundary(end) {
            end -= 1;
        }
        prompt.truncate(end);
    }
    prompt
}

/// Runs a supervised, read-only decomposer loop against `workflow` (which must be in
/// `AwaitingApproval`), validating candidate `TaskGraph` outputs deterministically and
/// feeding concrete validation errors back into bounded repair attempts.
pub fn decompose_workflow(
    state_root: &Path,
    workflow: &Workflow,
    decomposer_preset: &AgentPreset,
    max_attempts: usize,
) -> Result<DecomposeOutcome> {
    ensure!(
        workflow.status == AgentStatus::AwaitingApproval,
        "workflow '{}' must be awaiting_approval before decomposition (status={:?})",
        workflow.id,
        workflow.status
    );
    let max_attempts = max_attempts.clamp(1, MAX_DECOMPOSE_ATTEMPTS);

    let stop = GlobalStop::open(state_root)?;
    stop.state()?.ensure_admission_allowed()?;

    decomposer_preset.backend.validate()?;
    let profile = &workflow.assignment.profile;
    let inspected = Repository::inspect(&profile.repository.checkout)?;
    ensure!(
        inspected.identity == profile.repository.identity
            && inspected.checkout == profile.repository.checkout,
        "workflow repository identity changed before decomposition"
    );
    let preset_repo = Repository::inspect(&decomposer_preset.repository)
        .context("decomposer preset repository does not resolve")?;
    ensure!(
        preset_repo.identity == profile.repository.identity,
        "decomposer preset '{}' belongs to repository '{}', not '{}'",
        decomposer_preset.name,
        preset_repo.identity,
        profile.repository.identity
    );

    let ranked_paths: Vec<String> = repo_index::suggest_files_for_objective(
        state_root,
        profile,
        &workflow.assignment.objective,
        &workflow.assignment.acceptance,
        16,
    )
    .map(|resp| resp.matched.into_iter().map(|m| m.path).collect())
    .unwrap_or_default();

    let decompose_dir = state_root
        .join("workflows")
        .join(&workflow.id)
        .join("decompose")
        .join(Uuid::new_v4().to_string());
    fs::create_dir_all(&decompose_dir)?;

    let worktree_dir = decompose_dir.join("worktree");
    git(
        &profile.repository.checkout,
        &[
            "-c",
            "core.autocrlf=false",
            "worktree",
            "add",
            "--detach",
            &worktree_dir.to_string_lossy(),
            &profile.repository.base,
        ],
    )
    .context("create read-only worktree for decomposition")?;
    let _worktree_guard = WorktreeGuard {
        repo_checkout: profile.repository.checkout.clone(),
        worktree: worktree_dir.clone(),
    };

    let mut attempts = Vec::new();
    let mut previous_feedback: Option<String> = None;

    for attempt in 1..=max_attempts {
        stop.state()?.ensure_admission_allowed()?;
        let started_at = now();
        let attempt_dir = decompose_dir.join(format!("attempt-{attempt}"));
        fs::create_dir_all(&attempt_dir)?;

        let prompt = build_decompose_prompt(
            workflow,
            &ranked_paths,
            attempt,
            max_attempts,
            previous_feedback.as_deref(),
        );
        let resolved_model = decomposer_preset
            .backend
            .resolve_live_model(decomposer_preset.backend.model())?;

        let command = match &decomposer_preset.backend {
            AgentBackend::Local(policy) => {
                let payload_path = attempt_dir.join("payload.json");
                let payload_bytes = serde_json::to_vec(&json!({
                    "system_prompt": "You are a read-only Clatterforge TaskGraph decomposer. Output ONLY one JSON object matching TASK_GRAPH_CONTRACT_V1.",
                    "user_payload": { "prompt": prompt },
                }))?;
                ensure!(
                    payload_bytes.len() <= MAX_TASK_GRAPH_JSON_BYTES,
                    "decomposer payload exceeds bounded limit"
                );
                fs::write(&payload_path, payload_bytes)?;
                policy.payload_command(&payload_path, &resolved_model)
            }
            other => {
                let mut cmd = other.command_with_model_and_effort(
                    &prompt,
                    &worktree_dir,
                    &resolved_model,
                    None,
                );
                apply_read_only_flags(other, &mut cmd)?;
                if matches!(other, AgentBackend::Agy(_)) {
                    cmd.args
                        .retain(|arg| arg != "--dangerously-skip-permissions");
                }
                cmd
            }
        };
        validate_command(&command)?;

        let mut process = decomposer_preset.backend.process(&command.executable.path);
        configure_environment_with(
            &mut process,
            Some(&decomposer_preset.backend),
            &decomposer_preset.env_passthrough,
        );
        process.args(&command.args).current_dir(&worktree_dir);

        let handle = OwnedProcess::spawn(
            &mut process,
            1024 * 1024,
            Some((
                &attempt_dir.join("execution.stdout.part"),
                &attempt_dir.join("execution.stderr.part"),
            )),
        )?;
        let res =
            handle.wait_observed_optional(Some(decomposer_preset.generation_timeout_ms), |_| {
                if stop.state()?.stopped {
                    return Ok(ProcessControl::Cancel);
                }
                Ok(ProcessControl::Continue)
            })?;
        let ended_at = now();
        let receipt: ProcessReceipt = process_receipt(
            res,
            command.argv(),
            &worktree_dir,
            &attempt_dir,
            "decompose",
        )?;

        if let Err(stop_err) = stop.state()?.ensure_admission_allowed() {
            let err_msg = format!("{stop_err:#}");
            let record_artifact = artifact(
                &attempt_dir.join("attempt.json"),
                &serde_json::to_vec_pretty(&json!({
                    "attempt": attempt,
                    "error": err_msg,
                    "receipt": receipt,
                }))?,
            )?;
            attempts.push(DecomposeAttemptRecord {
                attempt,
                started_at,
                ended_at,
                model: resolved_model,
                artifact: record_artifact,
                receipt_outcome: receipt.outcome.clone(),
                parse_error: Some(err_msg.clone()),
                validation: None,
            });
            return Ok(DecomposeOutcome::Failed {
                attempts,
                error: err_msg,
            });
        }

        if let Err(ro_err) = ensure_read_only_worktree(&worktree_dir, &profile.repository.base) {
            let err_msg = format!("{ro_err:#}");
            let record_artifact = artifact(
                &attempt_dir.join("attempt.json"),
                &serde_json::to_vec_pretty(&json!({
                    "attempt": attempt,
                    "error": err_msg,
                    "receipt": receipt,
                }))?,
            )?;
            attempts.push(DecomposeAttemptRecord {
                attempt,
                started_at,
                ended_at,
                model: resolved_model,
                artifact: record_artifact,
                receipt_outcome: receipt.outcome.clone(),
                parse_error: Some(err_msg.clone()),
                validation: None,
            });
            return Ok(DecomposeOutcome::Failed {
                attempts,
                error: err_msg,
            });
        }

        let payload_res = extract_json_payload_from_receipt(&decomposer_preset.backend, &receipt)
            .and_then(|raw| {
                let candidate = extract_single_json_object(&raw).unwrap_or(&raw);
                ensure!(
                    candidate.len() <= MAX_TASK_GRAPH_JSON_BYTES,
                    "TaskGraph JSON exceeds {MAX_TASK_GRAPH_JSON_BYTES} bytes"
                );
                let parsed: TaskGraph =
                    serde_json::from_str(candidate).context("invalid TaskGraph JSON schema")?;
                Ok(parsed)
            });

        match payload_res {
            Err(err) => {
                let err_msg = format!("{err:#}");
                let record_artifact = artifact(
                    &attempt_dir.join("attempt.json"),
                    &serde_json::to_vec_pretty(&json!({
                        "attempt": attempt,
                        "parse_error": err_msg,
                        "receipt": receipt,
                    }))?,
                )?;
                previous_feedback = Some(format!(
                    "Previous output failed receipt/JSON parsing: {err_msg}\nReturn ONLY one schema-valid TaskGraph JSON object."
                ));
                attempts.push(DecomposeAttemptRecord {
                    attempt,
                    started_at,
                    ended_at,
                    model: resolved_model,
                    artifact: record_artifact,
                    receipt_outcome: receipt.outcome.clone(),
                    parse_error: Some(err_msg),
                    validation: None,
                });
            }
            Ok(graph) => {
                let report = validate_task_graph(
                    &graph,
                    profile,
                    &profile.repository.checkout,
                    &ranked_paths,
                );
                let record_artifact = artifact(
                    &attempt_dir.join("attempt.json"),
                    &serde_json::to_vec_pretty(&json!({
                        "attempt": attempt,
                        "graph": graph,
                        "validation": report,
                        "receipt": receipt,
                    }))?,
                )?;
                attempts.push(DecomposeAttemptRecord {
                    attempt,
                    started_at,
                    ended_at,
                    model: resolved_model,
                    artifact: record_artifact,
                    receipt_outcome: receipt.outcome.clone(),
                    parse_error: None,
                    validation: Some(report.clone()),
                });
                if report.valid {
                    return Ok(DecomposeOutcome::Validated {
                        graph,
                        report,
                        attempts,
                    });
                }
                previous_feedback = Some(report.format_errors());
            }
        }
    }

    let summary = previous_feedback
        .unwrap_or_else(|| "decomposition did not produce a valid TaskGraph".into());
    Ok(DecomposeOutcome::Failed {
        attempts,
        error: format!(
            "task graph decomposition failed after {max_attempts} attempt(s): {summary}"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{AgentBackend, LocalAgentPolicy};
    use crate::codex::{Executable, PinnedCommand};
    use crate::workflow::builtin_router_config;
    use tempfile::TempDir;

    fn test_profile(repo: &Path, state: &Path) -> Profile {
        let exe = std::env::current_exe().unwrap();
        let make_worker = |name: &str, files: Vec<&str>, ctx_limit: u32| Worker {
            preset: AgentPreset {
                name: name.into(),
                repository: repo.to_path_buf(),
                backend: AgentBackend::Local(
                    LocalAgentPolicy::inspect(
                        &exe,
                        "http://127.0.0.1:11434".into(),
                        "qwen2.5:7b".into(),
                        None,
                    )
                    .unwrap(),
                ),
                allowed_files: files.into_iter().map(str::to_string).collect(),
                verification_files: vec!["Cargo.toml".into()],
                verify_executable: Executable::new(&exe).unwrap().path,
                verify_args: vec![],
                generation_timeout_ms: 5_000,
                generation_idle_timeout_ms: None,
                verification_timeout_ms: 5_000,
                created_by: "test".into(),
                created_at: 0,
                agentlet: None,
                tier: Some(if ctx_limit > 64_000 {
                    ModelTier::Frontier
                } else {
                    ModelTier::Local
                }),
                allowed_models: vec![if ctx_limit > 64_000 {
                    "claude-opus".into()
                } else {
                    "qwen2.5:7b".into()
                }],
                soft_timeouts: false,
                sandbox: None,
                env_passthrough: Vec::new(),
                workspace_setup: None,
                context_limit: Some(ctx_limit),
                output_limit: Some(2_048),
            },
            purpose: format!("{name} worker"),
        };
        Profile {
            name: "demo".into(),
            repository: Repository {
                checkout: repo.to_path_buf(),
                common_dir: repo.to_path_buf(),
                identity: "local://demo".into(),
                remotes: vec![],
                base: "deadbeef".into(),
                branch: Some("main".into()),
                platform: "local".into(),
            },
            inference: builtin_router_config(state),
            verifier: PinnedCommand {
                executable: Executable::new(&exe).unwrap(),
                args: vec![],
            },
            workers: vec![
                make_worker("small-impl", vec!["src/a.rs", "src/b.rs"], 16_384),
                make_worker(
                    "large-impl",
                    vec!["src/a.rs", "src/b.rs", "src/big.rs"],
                    131_072,
                ),
            ],
            max_steps: 4,
            decision_timeout_ms: 5_000,
            created_by: "test".into(),
            require_clean_checkout: false,
            workspace_setup: None,
        }
    }

    #[test]
    fn flags_unverifiable_human_acceptance_phrases() {
        let warnings = flag_unverifiable_acceptance(
            "Verify the rendered page at phone width, take screenshots, and wait for approval.",
        );
        assert_eq!(warnings.len(), 3);
    }

    #[test]
    fn validator_rejects_cycles_protected_edits_unverifiable_and_overflow() {
        let dir = TempDir::new().unwrap();
        let state = dir.path().join("state");
        let repo = dir.path().join("repo");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();
        fs::write(repo.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        fs::write(repo.join("src/b.rs"), "pub fn b() {}\n").unwrap();
        fs::write(repo.join("src/big.rs"), "let z = 1;\n".repeat(30_000)).unwrap();

        let profile = test_profile(&repo, &state);
        let bad = TaskGraph {
            schema_version: 1,
            nodes: vec![
                TaskNode {
                    id: "a".into(),
                    title: "Edit a".into(),
                    objective: "Update a".into(),
                    acceptance: "Take a screenshot at phone width".into(),
                    allowed_files: vec!["Cargo.toml".into()],
                    context_files: vec![],
                    depends_on: vec!["b".into()],
                    worker: None,
                    target_tier: None,
                },
                TaskNode {
                    id: "b".into(),
                    title: "Edit big".into(),
                    objective: "Update big".into(),
                    acceptance: "cargo test passes".into(),
                    allowed_files: vec!["src/big.rs".into()],
                    context_files: vec![],
                    depends_on: vec!["a".into()],
                    worker: None,
                    target_tier: Some(ModelTier::Local),
                },
            ],
            human_review_checklist: vec![],
            summary: None,
        };

        let report = validate_task_graph(&bad, &profile, &repo, &[]);
        assert!(!report.valid);
        let codes: BTreeSet<&str> = report.issues.iter().map(|i| i.code.as_str()).collect();
        assert!(
            codes.contains("unverifiable_acceptance"),
            "{:?}",
            report.issues
        );
        assert!(codes.contains("out_of_scope"), "{:?}", report.issues);
        assert!(codes.contains("dependency_cycle"), "{:?}", report.issues);
        assert!(
            codes.contains("tier_unavailable") || codes.contains("context_overflow"),
            "{:?}",
            report.issues
        );
    }

    #[test]
    fn validator_accepts_valid_dag_and_topologically_orders() {
        let dir = TempDir::new().unwrap();
        let state = dir.path().join("state");
        let repo = dir.path().join("repo");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();
        fs::write(repo.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        fs::write(repo.join("src/b.rs"), "pub fn b() {}\n").unwrap();

        let profile = test_profile(&repo, &state);
        // Declared b before a, with b depending on a -> topological order must run a then b.
        let graph = TaskGraph {
            schema_version: 1,
            nodes: vec![
                TaskNode {
                    id: "step-b".into(),
                    title: "Wire b".into(),
                    objective: "Call a from b".into(),
                    acceptance: "cargo test passes".into(),
                    allowed_files: vec!["src/b.rs".into()],
                    context_files: vec!["src/a.rs".into()],
                    depends_on: vec!["step-a".into()],
                    worker: None,
                    target_tier: None,
                },
                TaskNode {
                    id: "step-a".into(),
                    title: "Implement a".into(),
                    objective: "Add helper a".into(),
                    acceptance: "cargo test passes".into(),
                    allowed_files: vec!["src/a.rs".into()],
                    context_files: vec![],
                    depends_on: vec![],
                    worker: None,
                    target_tier: None,
                },
            ],
            human_review_checklist: vec![HumanChecklistItem {
                label: "Check mobile layout manually".into(),
                category: Some("visual".into()),
                source: Some("decomposer".into()),
            }],
            summary: Some("Two-step split".into()),
        };

        let report = validate_task_graph(&graph, &profile, &repo, &[]);
        assert!(report.valid, "{:?}", report.issues);
        assert_eq!(report.topological_order, vec!["step-a", "step-b"]);
        assert_eq!(report.sizing.len(), 2);
        assert!(report.sizing.iter().all(|s| s.fits));
        assert!(!graph.render_markdown().contains("Human Review Checklist"));
    }

    #[test]
    fn validator_reserves_step_budget_for_mandatory_completion_gates() {
        let dir = TempDir::new().unwrap();
        let state = dir.path().join("state");
        let repo = dir.path().join("repo");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();
        fs::write(repo.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        fs::write(repo.join("src/b.rs"), "pub fn b() {}\n").unwrap();

        let mut profile = test_profile(&repo, &state);
        profile.max_steps = 2;
        // Add a mandatory completion-gate review worker: 2 nodes + 1 gate = 3 > max_steps (2).
        let mut gate_preset = profile.workers[0].preset.clone();
        gate_preset.name = "reviewer".into();
        gate_preset.agentlet = Some(crate::agentlet::Definition {
            schema_version: 1,
            id: "reviewer".into(),
            version: 1,
            purpose: "Final review".into(),
            instructions: "Inspect diff read-only".into(),
            capability: Capability::Review,
            completion_gate: true,
            require_review_evidence: true,
            error_grammars: Vec::new(),
        });
        profile.workers.push(Worker {
            preset: gate_preset,
            purpose: "Final review".into(),
        });

        let graph = TaskGraph {
            schema_version: 1,
            nodes: vec![
                TaskNode {
                    id: "step-a".into(),
                    title: "A".into(),
                    objective: "Fix a".into(),
                    acceptance: "cargo test passes".into(),
                    allowed_files: vec!["src/a.rs".into()],
                    context_files: vec![],
                    depends_on: vec![],
                    worker: None,
                    target_tier: None,
                },
                TaskNode {
                    id: "step-b".into(),
                    title: "B".into(),
                    objective: "Fix b".into(),
                    acceptance: "cargo test passes".into(),
                    allowed_files: vec!["src/b.rs".into()],
                    context_files: vec![],
                    depends_on: vec!["step-a".into()],
                    worker: None,
                    target_tier: None,
                },
            ],
            human_review_checklist: vec![],
            summary: None,
        };

        let report = validate_task_graph(&graph, &profile, &repo, &[]);
        assert!(!report.valid);
        assert!(
            report.issues.iter().any(|i| i.code == "exceeds_max_steps"),
            "{:?}",
            report.issues
        );
    }
}
