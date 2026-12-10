"""Independently score Clatterforge direct-inference receipts against frozen medical datasets.

Separates three outcomes for every (model arm, track):
1. Process completion rate (Clatterforge job completed without ProtocolFailure/timeout/overflow)
2. Format compliance rate (strict `FINAL_ANSWER:` vs audited fallback vs unparseable)
3. Ground-truth accuracy + 95% Wilson CI + exact two-sided McNemar paired tests
"""
from __future__ import annotations

import argparse
import json
import math
import re
from collections import defaultdict
from datetime import datetime
from pathlib import Path

STRICT_MEDQA_LINE_RE = re.compile(
    r"^\s*FINAL_ANSWER\s*:\s*\(?([A-D])\)?\.?\s*$", re.IGNORECASE
)
SUBSTR_MEDQA_RE = re.compile(
    r"FINAL_ANSWER\s*:\s*\(?([A-D])\)?(?:\b|[.\s,)]|$)", re.IGNORECASE
)
FALLBACK_MEDQA_RE = re.compile(
    r"(?:answer|correct\s+option|correct\s+answer|choice)\s*(?:is|:)\s*\(?([A-D])\)?\b",
    re.IGNORECASE,
)
LINE_LETTER_RE = re.compile(r"^\s*\(?([A-D])\)?[.)]?\s*$")

STRICT_PUBMED_LINE_RE = re.compile(
    r"^\s*FINAL_ANSWER\s*:\s*(yes|no|maybe)\.?\s*$", re.IGNORECASE
)
SUBSTR_PUBMED_RE = re.compile(
    r"FINAL_ANSWER\s*:\s*(yes|no|maybe)\b", re.IGNORECASE
)
FALLBACK_PUBMED_RE = re.compile(
    r"(?:final\s+)?(?:answer|decision|conclusion)\s*(?:is|:)\s*(yes|no|maybe)\b",
    re.IGNORECASE,
)
LINE_PUBMED_RE = re.compile(r"^\s*(yes|no|maybe)[.!?\s]*$", re.IGNORECASE)

STRICT_FINAL_LINE_RE = re.compile(r"^\s*FINAL_ANSWER\s*:\s*(.+?)\s*$", re.IGNORECASE)
SUBSTR_FINAL_RE = re.compile(r"FINAL_ANSWER\s*:\s*(.+)", re.IGNORECASE)
DATE_RE = re.compile(r"\b(\d{1,2})/(\d{1,2})/(\d{4})\b")
STRICT_DATE_PAYLOAD_RE = re.compile(r"^\d{1,2}/\d{1,2}/\d{4}\.?$")
WEEKS_DAYS_RE = re.compile(
    r"(\d+)\s*(?:weeks?|wks?|w)\b(?:['\"]?\s*,?\s*(?:and\s+)?['\"]?(\d+)\s*(?:days?|d)\b)?",
    re.IGNORECASE,
)
STRICT_WEEKS_DAYS_PAYLOAD_RE = re.compile(
    r"^\(?['\"]?\d+\s*(?:weeks?|wks?|w)\b(?:\s*['\"]?\s*,?\s*(?:and\s+)?['\"]?\d+\s*(?:days?|d)\b)?['\"]?\)?\.?$",
    re.IGNORECASE,
)
NUM_RE = re.compile(r"[-+]?(?:(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?|\.\d+)(?:[eE][-+]?\d+)?")
STRICT_NUM_PAYLOAD_RE = re.compile(
    r"^[-+]?(?:(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?|\.\d+)(?:[eE][-+]?\d+)?\.?$"
)
BOXED_RE = re.compile(r"\\boxed\{([^}]+)\}")


def wilson_ci(k: int, n: int, z: float = 1.959963984540054) -> tuple[float, float]:
    if n == 0:
        return (0.0, 0.0)
    p = k / n
    denom = 1.0 + z * z / n
    center = (p + z * z / (2.0 * n)) / denom
    half = (z * math.sqrt((p * (1.0 - p) + z * z / (4.0 * n)) / n)) / denom
    return (max(0.0, center - half), min(1.0, center + half))


def exact_mcnemar_p(b: int, c: int) -> float:
    """Two-sided exact binomial McNemar p-value on discordant pairs (b, c)."""
    n = b + c
    if n == 0:
        return 1.0
    m = min(b, c)
    # Sum exact integer binomial coefficients and scale in log-space to avoid float overflow.
    total_int = sum(math.comb(n, i) for i in range(0, m + 1))
    prob = math.exp(math.log(total_int) - n * math.log(2.0))
    return min(1.0, 2.0 * prob)


def median(values: list[float]) -> float | None:
    if not values:
        return None
    s = sorted(values)
    mid = len(s) // 2
    if len(s) % 2 == 1:
        return s[mid]
    return 0.5 * (s[mid - 1] + s[mid])


def percentile(values: list[float], pct: float) -> float | None:
    if not values:
        return None
    s = sorted(values)
    idx = min(len(s) - 1, max(0, math.ceil(pct * len(s)) - 1))
    return s[idx]


def last_non_empty_line(text: str) -> str:
    for line in reversed(text.splitlines()):
        stripped = line.strip()
        if stripped:
            return stripped
    return ""


def parse_medqa(text: str) -> tuple[str | None, str]:
    last_line = last_non_empty_line(text)
    if last_line:
        m_strict = STRICT_MEDQA_LINE_RE.match(last_line)
        if m_strict:
            return m_strict.group(1).upper(), "strict"
    matches = SUBSTR_MEDQA_RE.findall(text)
    if matches:
        return matches[-1].upper(), "fallback"
    fb = FALLBACK_MEDQA_RE.findall(text)
    if fb:
        return fb[-1].upper(), "fallback"
    if last_line:
        m = LINE_LETTER_RE.match(last_line)
        if m:
            return m.group(1).upper(), "fallback"
    return None, "unparseable"


def parse_pubmedqa(text: str) -> tuple[str | None, str]:
    last_line = last_non_empty_line(text)
    if last_line:
        m_strict = STRICT_PUBMED_LINE_RE.match(last_line)
        if m_strict:
            return m_strict.group(1).lower(), "strict"
    matches = SUBSTR_PUBMED_RE.findall(text)
    if matches:
        return matches[-1].lower(), "fallback"
    fb = FALLBACK_PUBMED_RE.findall(text)
    if fb:
        return fb[-1].lower(), "fallback"
    if last_line:
        m = LINE_PUBMED_RE.match(last_line)
        if m:
            return m.group(1).lower(), "fallback"
    return None, "unparseable"


def normalize_date(raw: str) -> str | None:
    m = DATE_RE.search(raw)
    if not m:
        return None
    month, day, year = int(m.group(1)), int(m.group(2)), int(m.group(3))
    try:
        dt = datetime(year, month, day)
    except ValueError:
        return None
    return dt.strftime("%m/%d/%Y")


def normalize_weeks_days(raw: str) -> tuple[int, int] | None:
    m = WEEKS_DAYS_RE.search(raw)
    if not m:
        return None
    weeks = int(m.group(1))
    days = int(m.group(2)) if m.group(2) is not None else 0
    total_days = weeks * 7 + days
    return (total_days // 7, total_days % 7)


def effective_medcalc_type(item: dict) -> str:
    if item.get("effective_output_type"):
        return str(item["effective_output_type"])
    otype = item["output_type"]
    gt = str(item["ground_truth_answer"])
    if otype == "date" and "week" in gt.lower():
        return "weeks_days"
    if otype == "integer":
        for val in (gt, str(item["lower_limit"]), str(item["upper_limit"])):
            s = val.strip()
            if "." in s:
                return "decimal"
            try:
                int(s)
            except ValueError:
                return "decimal"
    return otype


def extract_number(raw: str) -> float | None:
    cleaned = raw.replace("−", "-")
    m = NUM_RE.search(cleaned)
    if not m:
        return None
    try:
        return float(m.group(0).replace(",", ""))
    except ValueError:
        return None


def _strict_payload_matches(payload: str, otype: str) -> bool:
    cleaned = payload.strip().replace("−", "-")
    if otype == "date":
        return bool(STRICT_DATE_PAYLOAD_RE.match(cleaned))
    if otype == "weeks_days":
        return bool(STRICT_WEEKS_DAYS_PAYLOAD_RE.match(cleaned))
    return bool(STRICT_NUM_PAYLOAD_RE.match(cleaned))


def parse_and_score_medcalc(text: str, item: dict) -> tuple[str | None, str, bool]:
    otype = effective_medcalc_type(item)
    gt_raw = item["ground_truth_answer"]

    last_line = last_non_empty_line(text)
    m_strict_line = STRICT_FINAL_LINE_RE.match(last_line) if last_line else None
    candidate: str | None = None
    mode = "unparseable"

    if m_strict_line:
        payload = m_strict_line.group(1).strip()
        if _strict_payload_matches(payload, otype):
            candidate = payload
            mode = "strict"

    if candidate is None:
        substr_matches = SUBSTR_FINAL_RE.findall(text)
        if substr_matches:
            candidate = substr_matches[-1].strip()
            mode = "fallback"
        else:
            boxed = BOXED_RE.findall(text)
            if boxed:
                candidate = boxed[-1].strip()
                mode = "fallback"
            else:
                tail = "\n".join(line for line in text.splitlines()[-4:] if line.strip())
                if otype == "date":
                    d = normalize_date(tail) or normalize_date(text)
                    if d is not None:
                        candidate = d
                        mode = "fallback"
                elif otype == "weeks_days":
                    wd = normalize_weeks_days(tail) or normalize_weeks_days(text)
                    if wd is not None:
                        candidate = f"{wd[0]} weeks, {wd[1]} days"
                        mode = "fallback"
                else:
                    nums = NUM_RE.findall(tail.replace("−", "-"))
                    if nums:
                        candidate = nums[-1]
                        mode = "fallback"

    if candidate is None:
        return None, "unparseable", False

    if otype == "date":
        pred_date = normalize_date(candidate)
        gt_date = normalize_date(gt_raw)
        if pred_date is None or gt_date is None:
            return candidate, mode if pred_date is not None else "unparseable", False
        return pred_date, mode, pred_date == gt_date

    if otype == "weeks_days":
        pred_wd = normalize_weeks_days(candidate)
        gt_wd = normalize_weeks_days(gt_raw)
        if pred_wd is None or gt_wd is None:
            return candidate, mode if pred_wd is not None else "unparseable", False
        return f"{pred_wd[0]} weeks, {pred_wd[1]} days", mode, pred_wd == gt_wd

    pred_num = extract_number(candidate)
    if pred_num is None:
        return candidate, "unparseable", False

    lo_f = float(item["lower_limit"])
    hi_f = float(item["upper_limit"])
    in_bounds = (lo_f - 1e-9) <= pred_num <= (hi_f + 1e-9)

    if otype == "integer":
        is_int_like = abs(pred_num - round(pred_num)) < 1e-6
        correct = is_int_like and in_bounds
        return str(int(round(pred_num)) if is_int_like else pred_num), mode, correct

    # decimal
    return str(pred_num), mode, in_bounds


def score_item(track: str, item: dict, receipt: dict) -> dict:
    completed = receipt.get("status") == "completed"
    text = receipt.get("answer") or ""
    if not completed:
        return {
            "item_id": item["id"],
            "completed": False,
            "parse_mode": "not_completed",
            "parsed_answer": None,
            "correct": False,
            "failure_kind": (receipt.get("failure") or {}).get("kind"),
            "failure_message": (receipt.get("failure") or {}).get("message"),
        }

    if track == "medqa":
        parsed, mode = parse_medqa(text)
        correct = parsed is not None and parsed == item["answer_idx"]
    elif track == "pubmedqa":
        parsed, mode = parse_pubmedqa(text)
        correct = parsed is not None and parsed == item["final_decision"]
    elif track == "medcalc":
        parsed, mode, correct = parse_and_score_medcalc(text, item)
    else:
        raise ValueError(f"Unknown track: {track}")

    return {
        "item_id": item["id"],
        "completed": True,
        "parse_mode": mode,
        "parsed_answer": parsed,
        "correct": correct,
        "failure_kind": None,
        "failure_message": None,
    }


def load_jsonl(path: Path) -> list[dict]:
    return [
        json.loads(line)
        for line in path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]


def summarize_arm_track(
    items: list[dict], receipts_by_id: dict[str, dict], track: str
) -> tuple[dict, dict[str, dict]]:
    scored_by_id: dict[str, dict] = {}
    completed_count = 0
    strict_count = 0
    fallback_count = 0
    unparseable_count = 0
    correct_count = 0
    strict_correct_count = 0
    failure_kinds: dict[str, int] = defaultdict(int)
    durations: list[float] = []
    reasoning_bytes_list: list[float] = []
    output_tokens_list: list[float] = []
    tok_per_sec_list: list[float] = []

    for item in items:
        iid = item["id"]
        rec = receipts_by_id.get(iid)
        if rec is None:
            scored_by_id[iid] = {
                "item_id": iid,
                "completed": False,
                "parse_mode": "missing",
                "parsed_answer": None,
                "correct": False,
                "failure_kind": "missing_receipt",
            }
            failure_kinds["missing_receipt"] += 1
            continue

        sc = score_item(track, item, rec)
        scored_by_id[iid] = sc
        if sc["completed"]:
            completed_count += 1
            if sc["parse_mode"] == "strict":
                strict_count += 1
            elif sc["parse_mode"] == "fallback":
                fallback_count += 1
            else:
                unparseable_count += 1

            if sc["correct"]:
                correct_count += 1
                if sc["parse_mode"] == "strict":
                    strict_correct_count += 1

            dur = rec.get("client_duration_ms")
            if isinstance(dur, (int, float)) and dur > 0:
                durations.append(float(dur))
            rb = rec.get("reasoning_bytes")
            if isinstance(rb, (int, float)):
                reasoning_bytes_list.append(float(rb))
            usage = rec.get("usage") or {}
            out_tok = usage.get("output_tokens") or usage.get("completion_tokens")
            if isinstance(out_tok, (int, float)) and out_tok > 0:
                output_tokens_list.append(float(out_tok))
                if isinstance(dur, (int, float)) and dur > 0:
                    tok_per_sec_list.append(float(out_tok) / (float(dur) / 1000.0))
        else:
            failure_kinds[sc.get("failure_kind") or "unknown_failure"] += 1

    n = len(items)
    lo, hi = wilson_ci(correct_count, n)
    cond_acc = (correct_count / completed_count) if completed_count else 0.0
    summary = {
        "total_items": n,
        "completed_items": completed_count,
        "process_completion_rate": round(completed_count / n, 4) if n else 0.0,
        "strict_format_count": strict_count,
        "fallback_format_count": fallback_count,
        "unparseable_count": unparseable_count,
        "strict_compliance_rate": round(strict_count / completed_count, 4) if completed_count else 0.0,
        "parseable_rate": round((strict_count + fallback_count) / completed_count, 4) if completed_count else 0.0,
        "correct_count": correct_count,
        "accuracy": round(correct_count / n, 4) if n else 0.0,
        "accuracy_ci_95": [round(lo, 4), round(hi, 4)],
        "strict_only_accuracy": round(strict_correct_count / n, 4) if n else 0.0,
        "accuracy_given_completed": round(cond_acc, 4),
        "failure_kinds": dict(sorted(failure_kinds.items())),
        "median_duration_ms": round(median(durations), 1) if durations else None,
        "p90_duration_ms": round(percentile(durations, 0.90), 1) if durations else None,
        "median_reasoning_bytes": round(median(reasoning_bytes_list), 1) if reasoning_bytes_list else None,
        "median_output_tokens": round(median(output_tokens_list), 1) if output_tokens_list else None,
        "median_tok_per_sec": round(median(tok_per_sec_list), 2) if tok_per_sec_list else None,
    }
    return summary, scored_by_id


PAIRED_COMPARISONS = [
    ("medgemma2-26b", "gemma4-26b"),
    ("medgemma2-e4b", "gemma4-latest"),
    ("medgemma2-26b", "medgemma-27b"),
    ("medgemma2-26b", "qwen3.8-27b"),
    ("medgemma2-26b", "medgemma2-26b-nothink"),
    ("medgemma2-e4b", "medgemma2-e4b-nothink"),
    ("gemma4-26b", "gemma4-26b-nothink"),
    ("gemma4-latest", "gemma4-latest-nothink"),
]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--datasets", type=Path, default=Path(".clatterforge/medgemma2-eval/datasets"))
    parser.add_argument("--runs", type=Path, default=Path(".clatterforge/medgemma2-eval/runs"))
    parser.add_argument("--out", type=Path, default=Path(".clatterforge/medgemma2-eval/results"))
    parser.add_argument("--split", choices=("sample", "full"), default="sample")
    parser.add_argument("--limit", type=int, default=0, help="Score first N items per track; 0 = all")
    args = parser.parse_args()

    datasets_dir = args.datasets.resolve()
    runs_dir = args.runs.resolve()
    out_dir = args.out.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    manifest = json.loads((datasets_dir / "manifest.json").read_text(encoding="utf-8"))
    dataset_items: dict[str, list[dict]] = {}
    for track, info in manifest["tracks"].items():
        fn = info[f"{args.split}_file"]
        items = load_jsonl(datasets_dir / fn)
        if args.limit > 0:
            items = items[: args.limit]
        dataset_items[track] = items

    arm_dirs = sorted(p for p in runs_dir.iterdir() if p.is_dir()) if runs_dir.is_dir() else []
    results: dict[str, dict[str, dict]] = defaultdict(dict)
    scored_matrix: dict[str, dict[str, dict[str, dict]]] = defaultdict(dict)
    arm_meta: dict[str, dict] = {}

    for arm_dir in arm_dirs:
        arm_id = arm_dir.name
        meta_path = arm_dir / "meta.json"
        if meta_path.is_file():
            arm_meta[arm_id] = json.loads(meta_path.read_text(encoding="utf-8"))
        for track, items in dataset_items.items():
            track_dir = arm_dir / track
            if not track_dir.is_dir():
                continue
            receipts: dict[str, dict] = {}
            for p in track_dir.glob("*.json"):
                rec = json.loads(p.read_text(encoding="utf-8"))
                receipts[rec["item_id"]] = rec
            if not receipts:
                continue
            summary, scored_by_id = summarize_arm_track(items, receipts, track)
            results[arm_id][track] = summary
            scored_matrix[arm_id][track] = scored_by_id

    # Paired McNemar comparisons across shared tracks.
    paired: list[dict] = []
    for track, items in dataset_items.items():
        ids = [it["id"] for it in items]
        for arm_a, arm_b in PAIRED_COMPARISONS:
            if track not in scored_matrix.get(arm_a, {}) or track not in scored_matrix.get(arm_b, {}):
                continue
            sa = scored_matrix[arm_a][track]
            sb = scored_matrix[arm_b][track]
            both_correct = a_only = b_only = both_wrong = 0
            for iid in ids:
                ca = bool(sa[iid]["correct"])
                cb = bool(sb[iid]["correct"])
                if ca and cb:
                    both_correct += 1
                elif ca and not cb:
                    a_only += 1
                elif not ca and cb:
                    b_only += 1
                else:
                    both_wrong += 1
            acc_a = results[arm_a][track]["accuracy"]
            acc_b = results[arm_b][track]["accuracy"]
            paired.append({
                "track": track,
                "arm_a": arm_a,
                "arm_b": arm_b,
                "n": len(ids),
                "acc_a": acc_a,
                "acc_b": acc_b,
                "delta_pp": round((acc_a - acc_b) * 100.0, 2),
                "both_correct": both_correct,
                "a_only": a_only,
                "b_only": b_only,
                "both_wrong": both_wrong,
                "mcnemar_p": exact_mcnemar_p(a_only, b_only),
            })

    summary_doc = {
        "schema_version": 1,
        "split": args.split,
        "limit": args.limit,
        "dataset_manifest_seed": manifest["seed"],
        "arms": {k: arm_meta.get(k, {}) for k in sorted(results.keys())},
        "results": {k: results[k] for k in sorted(results.keys())},
        "paired_mcnemar": paired,
    }
    (out_dir / "summary.json").write_text(json.dumps(summary_doc, indent=2) + "\n", encoding="utf-8")

    # Write per-item scored matrix for bundle export.
    (out_dir / "scored_items.json").write_text(json.dumps(scored_matrix, indent=2) + "\n", encoding="utf-8")

    # Render Markdown report.
    limit_note = f", limit `{args.limit}`" if args.limit > 0 else ""
    lines = [
        "# MedGemma 2 Local Verification Benchmark Report",
        "",
        f"Split: `{args.split}` (seed `{manifest['seed']}`{limit_note})",
        "",
    ]
    for track in ("medqa", "medcalc", "pubmedqa"):
        rows_for_track = [
            (arm_id, results[arm_id][track])
            for arm_id in results
            if track in results[arm_id]
        ]
        if not rows_for_track:
            continue
        rows_for_track.sort(key=lambda x: (-x[1]["accuracy"], x[0]))
        lines.extend([
            f"## Track: {track}",
            "",
            "| Arm | Completed | Strict Format | Unparseable | Accuracy (95% CI) | Med Latency (ms) | Med Reasoning (B) |",
            "|---|---:|---:|---:|---:|---:|---:|",
        ])
        for arm_id, s in rows_for_track:
            ci = s["accuracy_ci_95"]
            lines.append(
                f"| `{arm_id}` | {s['completed_items']}/{s['total_items']} "
                f"| {s['strict_format_count']}/{s['completed_items']} "
                f"| {s['unparseable_count']} "
                f"| **{s['accuracy']*100:.1f}%** ({ci[0]*100:.1f}–{ci[1]*100:.1f}%) "
                f"| {s['median_duration_ms'] or '—'} "
                f"| {s['median_reasoning_bytes'] if s['median_reasoning_bytes'] is not None else '—'} |"
            )
        lines.append("")

    if paired:
        lines.extend([
            "## Paired McNemar Comparisons",
            "",
            "| Track | Arm A | Arm B | Delta (pp) | A-only / B-only | Exact p |",
            "|---|---|---|---:|---:|---:|",
        ])
        for p in paired:
            mp = p["mcnemar_p"]
            mp_str = f"{mp:.3e}" if 0 < mp < 1e-4 else f"{mp:.4g}"
            lines.append(
                f"| `{p['track']}` | `{p['arm_a']}` ({p['acc_a']*100:.1f}%) "
                f"| `{p['arm_b']}` ({p['acc_b']*100:.1f}%) "
                f"| {p['delta_pp']:+.1f} | {p['a_only']} / {p['b_only']} | {mp_str} |"
            )
        lines.append("")

    (out_dir / "REPORT.md").write_text("\n".join(lines), encoding="utf-8")
    print(f"Wrote {out_dir / 'summary.json'} and {out_dir / 'REPORT.md'}")


if __name__ == "__main__":
    main()
