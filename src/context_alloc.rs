//! Token-aware context allocation and read-only excerpting (#114).
//!
//! Computes how a dispatched stage's editable and read-only files fit inside the routed
//! model's context window *before* dispatch, preferring an Ollama `/api/tokenize` count when
//! a loopback/private local endpoint exposes it and falling back deterministically to a
//! conservative code-aware character heuristic with explicit provenance.

use crate::{
    agent_preset::AgentPreset,
    agents::{AgentBackend, ModelTier},
    inference::config::{Config as InferenceConfig, local_url},
    orchestration::safe_file,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, io::Read, path::Path, time::Duration};

const PROMPT_WRAPPER_RESERVE_TOKENS: u64 = 1024;
const MIN_EXCERPT_BUDGET_TOKENS: u64 = 256;
const EXCERPT_MIN_BYTES: usize = 512;
const CONSERVATIVE_BYTES_PER_TOKEN: f64 = 3.4;
pub(crate) const MAX_LOCAL_FILE_READ_BYTES: usize = 8 * 1024 * 1024;
const TOKENIZE_TIMEOUT_MS: u64 = 1500;
const MAX_TOKENIZE_RESPONSE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenCountMethod {
    OllamaTokenize,
    FamilyHeuristic,
    ByteConservative,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelWindow {
    pub context_limit: u32,
    pub output_limit: u32,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum FileAllocationMode {
    Full,
    Excerpted {
        kept_lines: usize,
        total_lines: usize,
        kept_bytes: usize,
        total_bytes: usize,
    },
    Omitted {
        reason: String,
    },
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocatedFile {
    pub path: String,
    #[serde(flatten)]
    pub mode: FileAllocationMode,
    pub bytes: usize,
    pub estimated_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextAllocation {
    pub model: String,
    pub context_limit: u32,
    pub output_limit: u32,
    pub window_source: String,
    pub available_input_tokens: u64,
    pub used_input_tokens: u64,
    pub token_method: TokenCountMethod,
    pub token_provenance: String,
    pub editable: Vec<AllocatedFile>,
    pub read_only: Vec<AllocatedFile>,
    pub fits: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overflow_reason: Option<String>,
}

/// Wire format passed via `--context-manifest` to `__local-agent-worker`.
///
/// Deserializes both the legacy bare `Vec<String>` manifest and the token-aware
/// `Allocated` payload so older tests and callers keep working unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LocalContextManifest {
    Legacy(Vec<String>),
    Allocated {
        max_bytes: usize,
        entries: Vec<LocalContextEntry>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalContextEntry {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omit_reason: Option<String>,
}

pub struct ContextAllocationInput<'a> {
    pub workspace: &'a Path,
    pub preset: &'a AgentPreset,
    pub model: &'a str,
    pub inference_config: Option<&'a InferenceConfig>,
    pub objective: &'a str,
    pub acceptance: &'a str,
    pub editable_files: &'a [String],
    pub explicit_context_files: &'a [String],
    pub verification_files: &'a [String],
    pub candidate_scope: &'a [String],
    pub ranked_paths: &'a [String],
    pub allow_http_tokenize: bool,
}

/// Resolves the routed model's effective context and output limits from explicit preset
/// overrides, inference target configuration, or conservative model-family defaults.
pub fn resolve_model_window(
    preset: &AgentPreset,
    model: &str,
    inference_config: Option<&InferenceConfig>,
) -> ModelWindow {
    if preset.context_limit.is_some() || preset.output_limit.is_some() {
        let target_match =
            inference_config.and_then(|cfg| cfg.targets.iter().find(|t| t.model == model));
        let inferred = infer_family_window(preset.backend.target(), model);
        let fallback_ctx = target_match.map(|t| t.context_limit).unwrap_or(inferred.0);
        let fallback_out = target_match.map(|t| t.output_limit).unwrap_or(inferred.1);
        let context_limit = preset.context_limit.unwrap_or(fallback_ctx);
        let mut output_limit = preset.output_limit.unwrap_or(fallback_out);
        if output_limit >= context_limit {
            output_limit = (context_limit / 4).max(128);
        }
        return ModelWindow {
            context_limit,
            output_limit,
            source: "preset_override".into(),
        };
    }

    if let Some(cfg) = inference_config
        && let Some(target) = cfg.targets.iter().find(|t| t.model == model)
    {
        let output_limit = if target.output_limit >= target.context_limit {
            (target.context_limit / 4).max(128)
        } else {
            target.output_limit
        };
        return ModelWindow {
            context_limit: target.context_limit,
            output_limit,
            source: format!("inference_target:{}", target.id),
        };
    }

    let (context_limit, output_limit, family_tag) =
        infer_family_window(preset.backend.target(), model);
    ModelWindow {
        context_limit,
        output_limit,
        source: format!("model_default:{family_tag}"),
    }
}

fn infer_family_window(backend_target: &str, model: &str) -> (u32, u32, &'static str) {
    let lower = model.trim().to_ascii_lowercase();
    if backend_target == "local-model"
        || ModelTier::infer(backend_target, model) == ModelTier::Local
    {
        if lower.contains("gemma4") || lower.contains("gemma-4") {
            return (131_072, 4_096, "gemma4_local");
        }
        if lower.contains("qwen2.5") || lower.contains("qwen3") {
            return (32_768, 4_096, "qwen_local");
        }
        return (32_768, 4_096, "local_default");
    }
    match ModelTier::infer(backend_target, model) {
        ModelTier::Fast | ModelTier::Standard | ModelTier::Frontier => {
            (128_000, 8_192, "cloud_tier")
        }
        ModelTier::Local => (32_768, 4_096, "local_default"),
    }
}

/// Estimates token count for `text`. Attempts Ollama's `/api/tokenize` on a loopback endpoint
/// when `allow_http_tokenize` is enabled, falling back cleanly to `FamilyHeuristic`.
pub fn estimate_tokens(
    text: &str,
    endpoint: Option<&str>,
    model: &str,
    allow_http_tokenize: bool,
) -> (u64, TokenCountMethod, String) {
    if allow_http_tokenize
        && let Some(raw_endpoint) = endpoint
        && let Ok(count) = try_ollama_tokenize(raw_endpoint, model, text)
    {
        return (
            count,
            TokenCountMethod::OllamaTokenize,
            format!("ollama:{raw_endpoint}/api/tokenize"),
        );
    }

    let tokens = heuristic_code_tokens(text);
    (
        tokens,
        TokenCountMethod::FamilyHeuristic,
        "heuristic:code-chars-v1".into(),
    )
}

pub fn heuristic_code_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let byte_est = ((text.len() as f64) / CONSERVATIVE_BYTES_PER_TOKEN).ceil() as u64;
    let mut symbol_runs = 0u64;
    let mut in_word = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            if !in_word {
                symbol_runs += 1;
                in_word = true;
            }
        } else {
            in_word = false;
            if !ch.is_whitespace() {
                symbol_runs += 1;
            }
        }
    }
    byte_est.max(symbol_runs).saturating_add(8)
}

fn try_ollama_tokenize(raw_endpoint: &str, model: &str, text: &str) -> Result<u64> {
    let trimmed = raw_endpoint.trim();
    let normalized = if trimmed.ends_with('/') {
        trimmed.to_string()
    } else {
        format!("{trimmed}/")
    };
    let base = local_url(&normalized)?;
    let url = base.join("api/tokenize")?;
    let body = serde_json::json!({
        "model": model,
        "prompt": text,
    });
    let timeout = Duration::from_millis(TOKENIZE_TIMEOUT_MS);
    let url_string = url.to_string();
    let model = model.to_string();
    let response_value: serde_json::Value = std::thread::scope(|s| -> Result<serde_json::Value> {
        s.spawn(move || -> Result<serde_json::Value> {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(async move {
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(timeout)
                    .build()?;
                let resp = client.post(url_string).json(&body).send().await?;
                ensure!(
                    resp.status().is_success(),
                    "tokenize HTTP {}",
                    resp.status()
                );
                let bytes = resp.bytes().await?;
                ensure!(
                    bytes.len() <= MAX_TOKENIZE_RESPONSE_BYTES,
                    "tokenize response exceeded bound"
                );
                Ok(serde_json::from_slice(&bytes)?)
            })
        })
        .join()
        .map_err(|_| anyhow::anyhow!("tokenize thread panicked"))?
    })?;
    let _ = model;

    if let Some(tokens) = response_value.get("tokens").and_then(|v| v.as_array()) {
        return Ok(tokens.len() as u64);
    }
    if let Some(count) = response_value.get("token_count").and_then(|v| v.as_u64()) {
        return Ok(count);
    }
    anyhow::bail!("unexpected Ollama /api/tokenize payload")
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn ceil_char_boundary(s: &str, min_bytes: usize) -> usize {
    let mut start = min_bytes.min(s.len());
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    start
}

/// Excerpts UTF-8 text to at most `max_bytes` using a ~65% head / ~35% tail split aligned on
/// line and UTF-8 character boundaries so both imports/declarations and definitions remain visible.
/// Returns `(excerpted_text, kept_lines, total_lines)`.
pub fn excerpt_text_to_bytes(text: &str, max_bytes: usize) -> (String, usize, usize) {
    let total_lines = text.lines().count();
    if text.len() <= max_bytes {
        return (text.to_string(), total_lines, total_lines);
    }
    let effective_max = max_bytes.max(EXCERPT_MIN_BYTES).min(text.len());
    if effective_max < 96 {
        let end = floor_char_boundary(text, max_bytes);
        let snippet = text[..end].to_string();
        let kept = snippet.lines().count();
        return (snippet, kept, total_lines);
    }

    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= 2 {
        let marker = "\n... [excerpted] ...\n";
        let usable = max_bytes.saturating_sub(marker.len());
        if usable < 64 {
            let end = floor_char_boundary(text, max_bytes);
            let snippet = text[..end].to_string();
            let kept = snippet.lines().count();
            return (snippet, kept, total_lines);
        }
        let head_end = floor_char_boundary(text, (usable * 65) / 100);
        let tail_want = usable.saturating_sub(head_end);
        let tail_start =
            ceil_char_boundary(text, text.len().saturating_sub(tail_want)).max(head_end);
        let combined = format!("{}{}{}", &text[..head_end], marker, &text[tail_start..]);
        let kept = combined.lines().count().min(total_lines);
        return (combined, kept, total_lines);
    }

    // Reserve space for the omission banner.
    let placeholder = "\n... [00000 lines omitted] ...\n";
    let usable = max_bytes.saturating_sub(placeholder.len());
    let head_budget = (usable * 65) / 100;
    let tail_budget = usable.saturating_sub(head_budget);

    let mut head_lines: Vec<String> = Vec::new();
    let mut head_used = 0usize;
    let mut head_idx = 0usize;
    while head_idx < lines.len() {
        let formatted = format!("{:>4}: {}", head_idx + 1, lines[head_idx]);
        let cost = formatted.len() + if head_lines.is_empty() { 0 } else { 1 };
        if head_used + cost > head_budget {
            break;
        }
        head_used += cost;
        head_lines.push(formatted);
        head_idx += 1;
    }

    let mut tail_lines_rev: Vec<String> = Vec::new();
    let mut tail_used = 0usize;
    let mut tail_idx = lines.len();
    while tail_idx > head_idx {
        let idx = tail_idx - 1;
        let formatted = format!("{:>4}: {}", idx + 1, lines[idx]);
        let cost = formatted.len() + if tail_lines_rev.is_empty() { 0 } else { 1 };
        if tail_used + cost > tail_budget {
            break;
        }
        tail_used += cost;
        tail_lines_rev.push(formatted);
        tail_idx = idx;
    }
    tail_lines_rev.reverse();

    if head_lines.is_empty() && tail_lines_rev.is_empty() {
        let end = floor_char_boundary(text, max_bytes);
        let snippet = text[..end].to_string();
        return (snippet, 1.min(total_lines), total_lines);
    }

    let omitted = tail_idx.saturating_sub(head_idx);
    let kept = head_lines.len() + tail_lines_rev.len();
    let mut out = String::new();
    out.push_str(&head_lines.join("\n"));
    if omitted > 0 {
        out.push_str(&format!("\n... [{omitted} lines omitted] ...\n"));
    } else if !head_lines.is_empty() && !tail_lines_rev.is_empty() {
        out.push('\n');
    }
    out.push_str(&tail_lines_rev.join("\n"));
    if out.len() > max_bytes {
        let end = floor_char_boundary(&out, max_bytes);
        out.truncate(end);
    }
    (out, kept, total_lines)
}

/// Excerpts `text` to fit within `max_tokens`.
pub fn excerpt_text_to_tokens(text: &str, max_tokens: u64) -> (String, usize, usize) {
    let approx_bytes = (max_tokens as f64 * CONSERVATIVE_BYTES_PER_TOKEN)
        .floor()
        .max(128.0) as usize;
    excerpt_text_to_bytes(text, approx_bytes)
}

/// Computes a deterministic per-model context allocation across editable files (required in full)
/// and prioritized read-only context files (excerpted when they exceed remaining headroom).
pub fn allocate_context(input: ContextAllocationInput<'_>) -> Result<ContextAllocation> {
    let workspace_canon = crate::repository::canonical(input.workspace)?;
    let window = resolve_model_window(input.preset, input.model, input.inference_config);
    let endpoint = match &input.preset.backend {
        AgentBackend::Local(policy) => Some(policy.endpoint.as_str()),
        _ => None,
    };

    let (prompt_tokens, mut method, mut provenance) = estimate_tokens(
        &format!("{}\n\n{}", input.objective, input.acceptance),
        endpoint,
        input.model,
        input.allow_http_tokenize,
    );
    let total_prompt_overhead = prompt_tokens.saturating_add(PROMPT_WRAPPER_RESERVE_TOKENS);
    let Some(available_input_tokens) = (window.context_limit as u64)
        .checked_sub(window.output_limit as u64)
        .and_then(|v| v.checked_sub(total_prompt_overhead))
        .filter(|v| *v > 0)
    else {
        return Ok(ContextAllocation {
            model: input.model.to_string(),
            context_limit: window.context_limit,
            output_limit: window.output_limit,
            window_source: window.source,
            available_input_tokens: 0,
            used_input_tokens: 0,
            token_method: method,
            token_provenance: provenance,
            editable: Vec::new(),
            read_only: Vec::new(),
            fits: false,
            overflow_reason: Some(format!(
                "model '{}' window ({}/{} limit) cannot fit output reserve plus {} prompt/wrapper tokens",
                input.model, window.context_limit, window.output_limit, total_prompt_overhead
            )),
        });
    };

    let mut editable_alloc = Vec::new();
    let mut editable_set = BTreeSet::new();
    let mut used_tokens = 0u64;
    let mut overflow_files: Vec<(String, u64)> = Vec::new();

    for rel in input.editable_files {
        if !editable_set.insert(rel.clone()) {
            continue;
        }
        let full = safe_file(&workspace_canon, rel)?;
        if !full.is_file() {
            editable_alloc.push(AllocatedFile {
                path: rel.clone(),
                mode: FileAllocationMode::Missing,
                bytes: 0,
                estimated_tokens: 0,
            });
            continue;
        }
        let meta = fs::metadata(&full)?;
        ensure!(
            meta.len() <= MAX_LOCAL_FILE_READ_BYTES as u64,
            "editable file {rel} ({} bytes) exceeds maximum single-file bound ({MAX_LOCAL_FILE_READ_BYTES} bytes)",
            meta.len()
        );
        let mut buf = Vec::new();
        fs::File::open(&full)?
            .take(MAX_LOCAL_FILE_READ_BYTES as u64 + 1)
            .read_to_end(&mut buf)?;
        let Ok(text) = String::from_utf8(buf) else {
            if !matches!(input.preset.backend, AgentBackend::Local(_)) {
                editable_alloc.push(AllocatedFile {
                    path: rel.clone(),
                    mode: FileAllocationMode::Omitted {
                        reason: "binary / non-UTF-8 file".into(),
                    },
                    bytes: meta.len() as usize,
                    estimated_tokens: 0,
                });
                continue;
            }
            anyhow::bail!("editable file {rel} is not valid UTF-8 text");
        };
        let bytes = text.len();
        let (toks, tok_method, tok_prov) =
            estimate_tokens(&text, endpoint, input.model, input.allow_http_tokenize);
        if tok_method == TokenCountMethod::OllamaTokenize {
            method = tok_method;
            provenance = tok_prov;
        }
        used_tokens = used_tokens.saturating_add(toks);
        if used_tokens > available_input_tokens {
            overflow_files.push((rel.clone(), toks));
        }
        editable_alloc.push(AllocatedFile {
            path: rel.clone(),
            mode: FileAllocationMode::Full,
            bytes,
            estimated_tokens: toks,
        });
    }

    if !overflow_files.is_empty() {
        let names: Vec<String> = overflow_files
            .iter()
            .map(|(p, t)| format!("{p} (~{t} tok)"))
            .collect();
        let overflow_reason = Some(format!(
            "required editable files need ~{used_tokens} tokens, exceeding available input budget of {available_input_tokens} tokens on '{}' ({}/{} limit): {}",
            input.model,
            window.context_limit,
            window.output_limit,
            names.join(", ")
        ));
        return Ok(ContextAllocation {
            model: input.model.to_string(),
            context_limit: window.context_limit,
            output_limit: window.output_limit,
            window_source: window.source,
            available_input_tokens,
            used_input_tokens: used_tokens,
            token_method: method,
            token_provenance: provenance,
            editable: editable_alloc,
            read_only: Vec::new(),
            fits: false,
            overflow_reason,
        });
    }

    // Prioritize read-only files cleanly without duplicates:
    // 1) Explicit task/node context_files
    // 2) Ranked paths suggested by repo_index
    // 3) Protected verification_files
    // 4) Remaining sibling scope paths
    let mut ordered_ro: Vec<String> = Vec::new();
    let mut seen_ro = editable_set;
    for path in input
        .explicit_context_files
        .iter()
        .chain(input.ranked_paths.iter())
        .chain(input.verification_files.iter())
        .chain(input.candidate_scope.iter())
    {
        if seen_ro.insert(path.clone()) {
            ordered_ro.push(path.clone());
        }
    }

    let mut read_only_alloc = Vec::new();
    for rel in ordered_ro {
        let Ok(full) = safe_file(&workspace_canon, &rel) else {
            continue;
        };
        if !full.is_file() {
            read_only_alloc.push(AllocatedFile {
                path: rel,
                mode: FileAllocationMode::Missing,
                bytes: 0,
                estimated_tokens: 0,
            });
            continue;
        }
        let Ok(meta) = fs::metadata(&full) else {
            read_only_alloc.push(AllocatedFile {
                path: rel,
                mode: FileAllocationMode::Omitted {
                    reason: "unreadable".into(),
                },
                bytes: 0,
                estimated_tokens: 0,
            });
            continue;
        };
        let total_bytes = meta.len() as usize;
        if total_bytes > MAX_LOCAL_FILE_READ_BYTES {
            read_only_alloc.push(AllocatedFile {
                path: rel,
                mode: FileAllocationMode::Omitted {
                    reason: "exceeds max read cap".into(),
                },
                bytes: 0,
                estimated_tokens: 0,
            });
            continue;
        }
        let mut buf = Vec::new();
        if fs::File::open(&full)
            .and_then(|f| {
                f.take(MAX_LOCAL_FILE_READ_BYTES as u64 + 1)
                    .read_to_end(&mut buf)
            })
            .is_err()
        {
            read_only_alloc.push(AllocatedFile {
                path: rel,
                mode: FileAllocationMode::Omitted {
                    reason: "unreadable".into(),
                },
                bytes: 0,
                estimated_tokens: 0,
            });
            continue;
        }
        let Ok(text) = String::from_utf8(buf) else {
            read_only_alloc.push(AllocatedFile {
                path: rel,
                mode: FileAllocationMode::Omitted {
                    reason: "not UTF-8 text".into(),
                },
                bytes: 0,
                estimated_tokens: 0,
            });
            continue;
        };

        let remaining_tokens = available_input_tokens.saturating_sub(used_tokens);
        let (toks, tok_method, tok_prov) =
            estimate_tokens(&text, endpoint, input.model, input.allow_http_tokenize);
        if tok_method == TokenCountMethod::OllamaTokenize {
            method = tok_method;
            provenance = tok_prov;
        }
        if toks <= remaining_tokens {
            used_tokens = used_tokens.saturating_add(toks);
            read_only_alloc.push(AllocatedFile {
                path: rel,
                mode: FileAllocationMode::Full,
                bytes: text.len(),
                estimated_tokens: toks,
            });
        } else if remaining_tokens >= MIN_EXCERPT_BUDGET_TOKENS {
            let mut target_toks = remaining_tokens;
            let (mut excerpt, mut kept_lines, mut total_lines) =
                excerpt_text_to_tokens(&text, target_toks);
            let mut ex_tokens = heuristic_code_tokens(&excerpt);
            while ex_tokens > remaining_tokens && target_toks > 64 {
                target_toks = (target_toks * 3) / 4;
                let (next_ex, next_kl, next_tl) = excerpt_text_to_tokens(&text, target_toks);
                excerpt = next_ex;
                kept_lines = next_kl;
                total_lines = next_tl;
                ex_tokens = heuristic_code_tokens(&excerpt);
            }
            if ex_tokens <= remaining_tokens {
                let kept_bytes = excerpt.len();
                used_tokens = used_tokens.saturating_add(ex_tokens);
                read_only_alloc.push(AllocatedFile {
                    path: rel,
                    mode: FileAllocationMode::Excerpted {
                        kept_lines,
                        total_lines,
                        kept_bytes,
                        total_bytes: text.len(),
                    },
                    bytes: kept_bytes,
                    estimated_tokens: ex_tokens,
                });
            } else {
                read_only_alloc.push(AllocatedFile {
                    path: rel,
                    mode: FileAllocationMode::Omitted {
                        reason: "context budget exhausted".into(),
                    },
                    bytes: 0,
                    estimated_tokens: 0,
                });
            }
        } else {
            read_only_alloc.push(AllocatedFile {
                path: rel,
                mode: FileAllocationMode::Omitted {
                    reason: "context budget exhausted".into(),
                },
                bytes: 0,
                estimated_tokens: 0,
            });
        }
    }

    Ok(ContextAllocation {
        model: input.model.to_string(),
        context_limit: window.context_limit,
        output_limit: window.output_limit,
        window_source: window.source,
        available_input_tokens,
        used_input_tokens: used_tokens,
        token_method: method,
        token_provenance: provenance,
        editable: editable_alloc,
        read_only: read_only_alloc,
        fits: true,
        overflow_reason: None,
    })
}

/// Converts a `ContextAllocation` into the bounded manifest payload consumed by
/// `__local-agent-worker --context-manifest <path>`.
pub fn to_local_context_manifest(alloc: &ContextAllocation) -> LocalContextManifest {
    let entries = alloc
        .read_only
        .iter()
        .map(|item| match &item.mode {
            FileAllocationMode::Full | FileAllocationMode::Missing => LocalContextEntry {
                path: item.path.clone(),
                max_bytes: None,
                omit_reason: None,
            },
            FileAllocationMode::Excerpted { kept_bytes, .. } => LocalContextEntry {
                path: item.path.clone(),
                max_bytes: Some((*kept_bytes).max(EXCERPT_MIN_BYTES)),
                omit_reason: None,
            },
            FileAllocationMode::Omitted { reason } => LocalContextEntry {
                path: item.path.clone(),
                max_bytes: None,
                omit_reason: Some(reason.clone()),
            },
        })
        .collect();
    let max_bytes = (alloc.available_input_tokens as usize)
        .saturating_mul(4)
        .clamp(64 * 1024, MAX_LOCAL_FILE_READ_BYTES);
    LocalContextManifest::Allocated { max_bytes, entries }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{AgentBackend, LocalAgentPolicy};
    use crate::codex::Executable;
    use std::io::Write as _;
    use tempfile::TempDir;

    fn local_preset(repo: &Path, endpoint: &str, model: &str) -> AgentPreset {
        let exe = std::env::current_exe().unwrap();
        AgentPreset {
            name: "local-dev".into(),
            repository: repo.to_path_buf(),
            backend: AgentBackend::Local(
                LocalAgentPolicy::inspect(&exe, endpoint.into(), model.into(), None).unwrap(),
            ),
            allowed_files: vec!["src/edit.rs".into()],
            verification_files: vec!["Cargo.toml".into()],
            verify_executable: Executable::new(&exe).unwrap().path,
            verify_args: vec![],
            generation_timeout_ms: 60_000,
            generation_idle_timeout_ms: None,
            verification_timeout_ms: 10_000,
            created_by: "test".into(),
            created_at: 0,
            agentlet: None,
            tier: Some(ModelTier::Local),
            allowed_models: vec![model.into()],
            soft_timeouts: false,
            sandbox: None,
            env_passthrough: Vec::new(),
            workspace_setup: None,
            context_limit: None,
            output_limit: None,
        }
    }

    #[test]
    fn resolves_32k_vs_128k_allocations_differently_and_excerpts_large_context() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("src/edit.rs"),
            "pub fn target() -> usize {\n    1\n}\n",
        )
        .unwrap();
        // ~140 KiB read-only reference file: fits 128k window cleanly, exceeds 32k so gets excerpted.
        let mut big = String::new();
        for i in 0..3200 {
            big.push_str(&format!(
                "pub fn helper_{i}(x: usize) -> usize {{ x + {i} }}\n"
            ));
        }
        fs::write(dir.path().join("src/big_ref.rs"), &big).unwrap();

        let mut p_32k = local_preset(dir.path(), "http://127.0.0.1:11434", "qwen2.5-coder:7b");
        p_32k.context_limit = Some(32_768);
        p_32k.output_limit = Some(4_096);

        let mut p_128k = local_preset(dir.path(), "http://127.0.0.1:11434", "gemma4:26b");
        p_128k.context_limit = Some(131_072);
        p_128k.output_limit = Some(4_096);

        let a_32k = allocate_context(ContextAllocationInput {
            workspace: dir.path(),
            preset: &p_32k,
            model: "qwen2.5-coder:7b",
            inference_config: None,
            objective: "Update target helper",
            acceptance: "cargo test passes",
            editable_files: &p_32k.allowed_files,
            explicit_context_files: &["src/big_ref.rs".into()],
            verification_files: &p_32k.verification_files,
            candidate_scope: &[],
            ranked_paths: &["src/big_ref.rs".into()],
            allow_http_tokenize: false,
        })
        .unwrap();

        let a_128k = allocate_context(ContextAllocationInput {
            workspace: dir.path(),
            preset: &p_128k,
            model: "gemma4:26b",
            inference_config: None,
            objective: "Update target helper",
            acceptance: "cargo test passes",
            editable_files: &p_128k.allowed_files,
            explicit_context_files: &["src/big_ref.rs".into()],
            verification_files: &p_128k.verification_files,
            candidate_scope: &[],
            ranked_paths: &["src/big_ref.rs".into()],
            allow_http_tokenize: false,
        })
        .unwrap();

        assert!(a_32k.fits);
        assert!(a_128k.fits);
        assert_eq!(a_32k.context_limit, 32_768);
        assert_eq!(a_128k.context_limit, 131_072);
        let ro_32k = a_32k
            .read_only
            .iter()
            .find(|f| f.path == "src/big_ref.rs")
            .unwrap();
        let ro_128k = a_128k
            .read_only
            .iter()
            .find(|f| f.path == "src/big_ref.rs")
            .unwrap();
        assert!(matches!(ro_32k.mode, FileAllocationMode::Excerpted { .. }));
        assert!(matches!(ro_128k.mode, FileAllocationMode::Full));
        assert!(ro_32k.bytes < ro_128k.bytes);
    }

    #[test]
    fn editable_overflow_marks_fits_false() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\n",
        )
        .unwrap();
        let huge = "let x = 1;\n".repeat(12_000);
        fs::write(dir.path().join("src/edit.rs"), huge).unwrap();

        let mut p_small = local_preset(dir.path(), "http://127.0.0.1:11434", "tiny:4b");
        p_small.context_limit = Some(4_096);
        p_small.output_limit = Some(512);

        let alloc = allocate_context(ContextAllocationInput {
            workspace: dir.path(),
            preset: &p_small,
            model: "tiny:4b",
            inference_config: None,
            objective: "Refactor file",
            acceptance: "cargo test passes",
            editable_files: &p_small.allowed_files,
            explicit_context_files: &[],
            verification_files: &p_small.verification_files,
            candidate_scope: &[],
            ranked_paths: &[],
            allow_http_tokenize: false,
        })
        .unwrap();

        assert!(!alloc.fits);
        assert!(
            alloc
                .overflow_reason
                .as_deref()
                .unwrap()
                .contains("src/edit.rs")
        );
    }

    #[test]
    fn ollama_tokenize_endpoint_records_provenance_and_falls_back_cleanly() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.contains("/api/tokenize") {
                    let body = r#"{"tokens":[1,2,3,4,5,6,7]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                }
            }
        });

        let endpoint = format!("http://{addr}");
        let (count, method, prov) =
            estimate_tokens("hello world", Some(&endpoint), "qwen2.5-coder:7b", true);
        assert_eq!(count, 7);
        assert_eq!(method, TokenCountMethod::OllamaTokenize);
        assert!(prov.contains("/api/tokenize"));

        // Closed/unreachable port falls back cleanly without failing.
        let (fb_count, fb_method, fb_prov) = estimate_tokens(
            "hello world",
            Some("http://127.0.0.1:1"),
            "qwen2.5-coder:7b",
            true,
        );
        assert!(fb_count >= 8);
        assert_eq!(fb_method, TokenCountMethod::FamilyHeuristic);
        assert_eq!(fb_prov, "heuristic:code-chars-v1");

        drop(handle);
    }

    #[test]
    fn non_local_binary_editable_file_and_tiny_window_are_handled_safely() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("assets")).unwrap();
        fs::write(dir.path().join("assets/logo.bin"), [0xff, 0x00, 0xfe, 0x10]).unwrap();
        fs::write(dir.path().join("src.rs"), "pub fn ok() -> bool { true }\n").unwrap();

        let exe = std::env::current_exe().unwrap();
        let mut non_local = AgentPreset {
            name: "cli".into(),
            repository: dir.path().to_path_buf(),
            backend: AgentBackend::Codex(crate::codex::CodexPolicy {
                executable: crate::codex::Executable::new(&exe).unwrap(),
                home: dir.path().to_path_buf(),
                model: "gpt-5".into(),
                version: "codex-v1".into(),
                verifier: crate::codex::PinnedCommand {
                    executable: crate::codex::Executable::new(&exe).unwrap(),
                    args: vec![],
                },
            }),
            allowed_files: vec!["src.rs".into(), "assets/logo.bin".into()],
            verification_files: vec![],
            tier: None,
            allowed_models: vec![],
            context_limit: Some(16_384),
            output_limit: Some(2_048),
            verify_executable: exe,
            verify_args: vec![],
            generation_timeout_ms: 10_000,
            generation_idle_timeout_ms: None,
            verification_timeout_ms: 5_000,
            soft_timeouts: false,
            sandbox: None,
            env_passthrough: vec![],
            workspace_setup: None,
            agentlet: None,
            created_by: "t".into(),
            created_at: 1,
        };
        let ok_alloc = allocate_context(ContextAllocationInput {
            workspace: dir.path(),
            preset: &non_local,
            model: "gpt-5",
            inference_config: None,
            objective: "Update source",
            acceptance: "tests pass",
            editable_files: &non_local.allowed_files,
            explicit_context_files: &[],
            verification_files: &[],
            candidate_scope: &[],
            ranked_paths: &[],
            allow_http_tokenize: false,
        })
        .unwrap();
        assert!(ok_alloc.fits);
        let bin_entry = ok_alloc
            .editable
            .iter()
            .find(|e| e.path == "assets/logo.bin")
            .unwrap();
        assert!(matches!(bin_entry.mode, FileAllocationMode::Omitted { .. }));

        // Window too small for output reserve + prompt/wrapper tokens returns fits=false cleanly.
        non_local.context_limit = Some(1_024);
        non_local.output_limit = Some(512);
        let tiny_alloc = allocate_context(ContextAllocationInput {
            workspace: dir.path(),
            preset: &non_local,
            model: "gpt-5",
            inference_config: None,
            objective: "Update source",
            acceptance: "tests pass",
            editable_files: &["src.rs".into()],
            explicit_context_files: &[],
            verification_files: &[],
            candidate_scope: &[],
            ranked_paths: &[],
            allow_http_tokenize: false,
        })
        .unwrap();
        assert!(!tiny_alloc.fits);
        assert_eq!(tiny_alloc.available_input_tokens, 0);
    }
}
