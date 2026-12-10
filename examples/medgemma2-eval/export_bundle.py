"""Package sanitized MedGemma 2 benchmark scripts, configs, and receipts for peer review.

Outputs to `site/downloads/medgemma2-eval/`:
- `evidence.zip`
- `README.txt`
- `SHA256SUMS.txt`

Also scans all text members inside `evidence.zip` and `README.txt` for personal
paths, emails, tailnet/tunnel hosts, and private keys before completing.
"""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import re
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parents[1]


def load_privacy_checker():
    spec = importlib.util.spec_from_file_location(
        "check_privacy", REPO_ROOT / "scripts" / "check-privacy.py"
    )
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def sanitize_text(text: str, state_root: Path) -> str:
    pairs = [
        (str(state_root), "<state>"),
        (str(state_root).replace("\\", "/"), "<state>"),
        (str(REPO_ROOT), "<checkout>"),
        (str(REPO_ROOT).replace("\\", "/"), "<checkout>"),
        (str(Path.home()), "<home>"),
        (str(Path.home()).replace("\\", "/"), "<home>"),
    ]
    # Replace longest prefixes first so nested state paths map to <state> before <checkout>.
    pairs.sort(key=lambda item: len(item[0]), reverse=True)
    out = text
    for src, dst in pairs:
        if src:
            out = out.replace(src, dst)
    # Catch any remaining Windows/POSIX user home prefixes.
    out = re.sub(
        r"(?:[A-Za-z]:(?:\\\\|\\|/)+Users(?:\\\\|\\|/)+|/(?:home|Users)/)[A-Za-z0-9._-]+",
        "<home>",
        out,
    )
    return out


def sanitize_value(obj, state_root: Path):
    if isinstance(obj, str):
        return sanitize_text(obj, state_root)
    if isinstance(obj, list):
        return [sanitize_value(item, state_root) for item in obj]
    if isinstance(obj, dict):
        return {k: sanitize_value(v, state_root) for k, v in obj.items()}
    return obj


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def compact_receipts_jsonl(
    runs_dir: Path, scored_items: dict, state_root: Path
) -> dict[str, bytes]:
    """Produce compact sanitized JSONL files per (arm, track)."""
    outputs: dict[str, bytes] = {}
    for arm_dir in sorted(p for p in runs_dir.iterdir() if p.is_dir()):
        arm_id = arm_dir.name
        for track_dir in sorted(p for p in arm_dir.iterdir() if p.is_dir()):
            track = track_dir.name
            scored_track = scored_items.get(arm_id, {}).get(track, {})
            lines: list[str] = []
            for p in sorted(track_dir.glob("*.json")):
                rec = json.loads(p.read_text(encoding="utf-8"))
                iid = rec["item_id"]
                sc = scored_track.get(iid, {})
                compact = sanitize_value(
                    {
                        "item_id": iid,
                        "arm_id": arm_id,
                        "track": track,
                        "temperature": rec.get("temperature"),
                        "status": rec.get("status"),
                        "request_digest": rec.get("request_digest"),
                        "artifact_digest": rec.get("artifact_digest"),
                        "resolved_model": rec.get("resolved_model"),
                        "reasoning": rec.get("reasoning"),
                        "reasoning_bytes": rec.get("reasoning_bytes"),
                        "client_duration_ms": rec.get("client_duration_ms"),
                        "usage": rec.get("usage"),
                        "terminal_events": rec.get("terminal_events"),
                        "failure": rec.get("failure"),
                        "parsed_answer": sc.get("parsed_answer"),
                        "parse_mode": sc.get("parse_mode"),
                        "correct": sc.get("correct"),
                        "answer": rec.get("answer") or "",
                    },
                    state_root,
                )
                lines.append(json.dumps(compact, ensure_ascii=False))
            if lines:
                rel = f"receipts/{arm_id}/{track}.jsonl"
                outputs[rel] = ("\n".join(lines) + "\n").encode("utf-8")
    return outputs


def build_readme_txt(summary: dict, manifest: dict) -> str:
    split = summary.get("split", "sample")
    limit = summary.get("limit", 0)
    limit_str = f", limit {limit}" if limit else ""
    seed = summary.get("dataset_manifest_seed")
    lines = [
        "Clatterforge / MedGemma 2 local verification benchmark",
        f"Split: {split} (seed {seed}{limit_str})",
        "",
        "Scope and disclaimer:",
        "- Text-only evaluation on local Ollama Q4_K_M / quantized weights via Clatterforge",
        "  Direct Inference (`clatterforge inference-create` / `inference-run`).",
        "- Temperature policy: thinking-ON arms use Modelfile-default temperature=1.0 (to avoid",
        "  greedy Q4_K_M thinking loops observed in pre-flight calibration at temp=0.0); non-thinking arms use temperature=0.0.",
        "- Pre-flight calibration note: at temperature=0.0 with thinking=true, Gemma 4 / MedGemma 2",
        "  frequently spun in self-verification loops until hitting the 4,096-token budget ceiling.",
        "- Does NOT evaluate MedGemma 2 2D/3D imaging, video, audio, or multi-turn FHIR/SQL tool loops.",
        "- Research / software verification benchmark only; NOT clinical or diagnostic validation.",
        "- Model weights carry their respective licenses (e.g. Google HAI-DEF terms for MedGemma).",
        "",
        "Quick re-run (from source checkout or extracted archive):",
        "  python prepare_datasets.py --out ./datasets",
        "  python run_eval.py --clatterforge /path/to/clatterforge --datasets ./datasets --out ./runs --thinking-ablation --ablation-all-tracks",
        "  python score_eval.py --datasets ./datasets --runs ./runs --out ./results",
        "",
        "Frozen dataset manifest checksums:",
    ]
    for track, info in sorted(manifest.get("tracks", {}).items()):
        lines.append(
            f"- {track}: {info['sample_file']} ({info['sample_count']} items) sha256={info['sample_sha256']}"
        )
    lines.extend(["", "Summary accuracy (overall / completed / strict format):"])
    for track in ("medqa", "medcalc", "pubmedqa"):
        track_rows = [
            (arm, res[track])
            for arm, res in summary.get("results", {}).items()
            if track in res
        ]
        if not track_rows:
            continue
        track_rows.sort(key=lambda x: (-x[1]["accuracy"], x[0]))
        lines.append(f"  [{track}]")
        for arm, s in track_rows:
            ci = s["accuracy_ci_95"]
            lines.append(
                f"  - {arm}: {s['accuracy']*100:.1f}% ({s['correct_count']}/{s['total_items']}, "
                f"95% CI {ci[0]*100:.1f}-{ci[1]*100:.1f}%), "
                f"completed={s['completed_items']}/{s['total_items']}, "
                f"strict={s['strict_format_count']}/{s['completed_items']}, "
                f"med_ms={s['median_duration_ms']}"
            )
    lines.extend([
        "",
        "Public export: host-specific paths replaced with <checkout>, <state>, and <home>.",
        "SHA256SUMS.txt covers README.txt and evidence.zip.",
    ])
    return "\n".join(lines) + "\n"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--state-root", type=Path, default=Path(".clatterforge/medgemma2-eval"))
    parser.add_argument("--out", type=Path, default=REPO_ROOT / "site/downloads/medgemma2-eval")
    args = parser.parse_args()

    state_root = args.state_root.resolve()
    datasets_dir = state_root / "datasets"
    runs_dir = state_root / "runs"
    results_dir = state_root / "results"
    out_dir = args.out.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    manifest = json.loads((datasets_dir / "manifest.json").read_text(encoding="utf-8"))
    summary = json.loads((results_dir / "summary.json").read_text(encoding="utf-8"))
    scored_items = json.loads((results_dir / "scored_items.json").read_text(encoding="utf-8"))
    report_md = (results_dir / "REPORT.md").read_text(encoding="utf-8")

    zip_members: dict[str, bytes] = {}
    for script_name in ("prepare_datasets.py", "run_eval.py", "score_eval.py", "export_bundle.py", "README.md"):
        p = HERE / script_name
        if p.is_file():
            zip_members[script_name] = p.read_bytes()

    zip_members["datasets/manifest.json"] = (
        json.dumps(sanitize_value(manifest, state_root), indent=2) + "\n"
    ).encode("utf-8")
    zip_members["results/summary.json"] = (
        json.dumps(sanitize_value(summary, state_root), indent=2) + "\n"
    ).encode("utf-8")
    zip_members["results/REPORT.md"] = sanitize_text(report_md, state_root).encode("utf-8")

    # Sanitized Clatterforge configs & arm metadata (decode JSON first so Windows escapes normalize).
    for arm_dir in sorted(p for p in runs_dir.iterdir() if p.is_dir()):
        for fn in ("config.json", "meta.json"):
            fp = arm_dir / fn
            if fp.is_file():
                decoded = json.loads(fp.read_text(encoding="utf-8"))
                zip_members[f"configs/{arm_dir.name}/{fn}"] = (
                    json.dumps(sanitize_value(decoded, state_root), indent=2) + "\n"
                ).encode("utf-8")

    zip_members.update(compact_receipts_jsonl(runs_dir, scored_items, state_root))

    privacy = load_privacy_checker()
    privacy_problems: list[str] = []
    for member_name, payload in zip_members.items():
        text = payload.decode("utf-8")
        for kind, match in privacy.findings_in_text(text):
            privacy_problems.append(f"evidence.zip:{member_name}: {kind}: {match}")

    readme_txt = sanitize_text(build_readme_txt(summary, manifest), state_root)
    for kind, match in privacy.findings_in_text(readme_txt):
        privacy_problems.append(f"README.txt: {kind}: {match}")

    if privacy_problems:
        raise RuntimeError("Privacy check failed on bundle:\n" + "\n".join(privacy_problems))

    readme_path = out_dir / "README.txt"
    readme_path.write_bytes(readme_txt.encode("utf-8"))

    zip_path = out_dir / "evidence.zip"
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for member_name, payload in sorted(zip_members.items()):
            info = zipfile.ZipInfo(member_name, date_time=(2026, 12, 9, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            zf.writestr(info, payload)

    sums_path = out_dir / "SHA256SUMS.txt"
    sums_lines = [
        f"{sha256_file(readme_path)}  README.txt",
        f"{sha256_file(zip_path)}  evidence.zip",
    ]
    sums_path.write_bytes(("\n".join(sums_lines) + "\n").encode("utf-8"))

    zip_mb = zip_path.stat().st_size / (1024 * 1024)
    print(f"Exported {zip_path} ({zip_mb:.2f} MiB, {len(zip_members)} members), privacy clean.")
    if zip_mb > 20.0:
        print("WARNING: evidence.zip exceeds 20 MiB; trim verbose fields before committing.")


if __name__ == "__main__":
    main()
