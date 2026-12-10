"""Run pinned, sequential medical benchmark evaluations through Clatterforge Direct Inference.

Drives `clatterforge inference-create` + `clatterforge inference-run` against local
Ollama models with pinned SHA-256 `expected_artifact_digest`, `temperature: 0.0`,
per-item checkpointing/resume, and full receipt preservation.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import time
import urllib.request
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class ArmSpec:
    arm_id: str
    model: str
    category: str
    context_limit: int
    max_output_tokens: int
    temperature: float
    reasoning_control: bool
    reasoning: bool | None
    stop: tuple[str, ...]
    tracks: tuple[str, ...] = ("medqa", "medcalc", "pubmedqa")
    is_ablation: bool = False


CORE_ARMS: tuple[ArmSpec, ...] = (
    ArmSpec("medgemma2-26b", "medgemma2:26b", "medical", 16384, 4096, 1.0, True, True, ()),
    ArmSpec("medgemma2-e4b", "medgemma2:e4b", "medical", 16384, 4096, 1.0, True, True, ()),
    ArmSpec("medgemma-27b", "medgemma:27b", "medical", 16384, 4096, 0.0, False, None, ("<end_of_turn>",)),
    ArmSpec("meditron-7b", "meditron:7b", "medical", 4096, 512, 0.0, False, None, ("<|im_end|>", "<|im_start|>")),
    ArmSpec("medllama2", "medllama2:latest", "medical", 4096, 512, 0.0, False, None, ("User:", "Assistant:")),
    ArmSpec("gemma4-26b", "gemma4:26b", "non_medical", 16384, 4096, 1.0, True, True, ()),
    ArmSpec("gemma4-latest", "gemma4:latest", "non_medical", 16384, 4096, 1.0, True, True, ()),
    ArmSpec("gemma4-31b", "gemma4:31b", "non_medical", 16384, 4096, 1.0, True, True, ()),
    ArmSpec("qwen3.8-27b", "qwen3.8:27b", "non_medical", 16384, 4096, 1.0, False, None, ()),
    ArmSpec("gpt-oss-20b", "gpt-oss:20b", "non_medical", 16384, 4096, 1.0, False, None, ()),
)

ABLATION_ARMS: tuple[ArmSpec, ...] = (
    ArmSpec("medgemma2-26b-nothink", "medgemma2:26b", "medical", 16384, 4096, 0.0, True, False, (), ("medqa",), True),
    ArmSpec("medgemma2-e4b-nothink", "medgemma2:e4b", "medical", 16384, 4096, 0.0, True, False, (), ("medqa",), True),
    ArmSpec("gemma4-26b-nothink", "gemma4:26b", "non_medical", 16384, 4096, 0.0, True, False, (), ("medqa",), True),
    ArmSpec("gemma4-latest-nothink", "gemma4:latest", "non_medical", 16384, 4096, 0.0, True, False, (), ("medqa",), True),
)


def fetch_ollama_tags(endpoint: str) -> dict[str, dict]:
    url = endpoint.rstrip("/") + "/api/tags"
    with urllib.request.urlopen(url, timeout=10) as resp:
        data = json.loads(resp.read().decode("utf-8"))
    return {m["name"]: m for m in data.get("models", [])}


def resolve_tag(model: str, tags: dict[str, dict]) -> dict:
    if model in tags:
        return tags[model]
    if f"{model}:latest" in tags:
        return tags[f"{model}:latest"]
    raise RuntimeError(f"Ollama model not found locally: {model}")


def inspect_ollama_show(model: str) -> dict:
    out = subprocess.check_output(
        ["ollama", "show", model], text=True, encoding="utf-8", errors="replace"
    )
    caps: list[str] = []
    in_caps = False
    for line in out.splitlines():
        if line.strip() == "Capabilities":
            in_caps = True
            continue
        if in_caps:
            if line and not line.startswith(" "):
                break
            if line.strip():
                caps.append(line.strip())
    return {"raw_capabilities": caps}


def build_messages(track: str, item: dict) -> list[dict]:
    if track == "medqa":
        opts = "\n".join(f"{k}) {item['options'][k]}" for k in ("A", "B", "C", "D"))
        sys_txt = (
            "You are answering a USMLE-style 4-option medical multiple-choice question. "
            "Keep your reasoning brief and concise without repeating calculations or second-guessing yourself, "
            "then end your response with a final line in the exact format:\n"
            "FINAL_ANSWER: <LETTER>\n"
            "where <LETTER> is A, B, C, or D."
        )
        usr_txt = f"Question:\n{item['question']}\n\nOptions:\n{opts}"
    elif track == "medcalc":
        otype = item.get("effective_output_type") or item["output_type"]
        if otype == "date":
            fmt_hint = "a date in MM/DD/YYYY format (for example: FINAL_ANSWER: 09/11/2014)"
        elif otype == "weeks_days":
            fmt_hint = (
                'weeks and days in the exact format "<W> weeks, <D> days" '
                "(for example: FINAL_ANSWER: 17 weeks, 6 days)"
            )
        elif otype == "integer":
            fmt_hint = "a single integer with no units (for example: FINAL_ANSWER: 3)"
        else:
            fmt_hint = "a single decimal number with no units (for example: FINAL_ANSWER: 25.24)"
        sys_txt = (
            "You are solving a clinical calculation problem from a patient note. "
            "Read the note carefully, perform the requested calculation accurately, "
            "keep your reasoning brief and concise without repeating calculations or second-guessing yourself, "
            "and end your response with a final line in the exact format:\n"
            f"FINAL_ANSWER: <VALUE>\nwhere <VALUE> is {fmt_hint}."
        )
        usr_txt = f"Patient Note:\n{item['patient_note']}\n\nQuestion:\n{item['question']}"
    elif track == "pubmedqa":
        ctx_parts = item.get("contexts") or []
        labels = item.get("labels") or []
        if labels and len(labels) == len(ctx_parts):
            ctx_txt = "\n".join(f"[{lbl}] {txt}" for lbl, txt in zip(labels, ctx_parts))
        else:
            ctx_txt = "\n".join(ctx_parts)
        sys_txt = (
            "You are answering a biomedical research question based on the provided abstract excerpts. "
            "Choose yes, no, or maybe, keep your reasoning brief and concise without repeating calculations or second-guessing yourself, "
            "and end your response with a final line in the exact format:\n"
            "FINAL_ANSWER: <DECISION>\nwhere <DECISION> is yes, no, or maybe."
        )
        usr_txt = f"Abstract Excerpts:\n{ctx_txt}\n\nQuestion:\n{item['question']}"
    else:
        raise ValueError(f"Unknown track: {track}")

    return [
        {"role": "system", "parts": [{"type": "text", "text": sys_txt}]},
        {"role": "user", "parts": [{"type": "text", "text": usr_txt}]},
    ]


def classify_create_failure(stderr_text: str) -> dict:
    lower = stderr_text.lower()
    if "context" in lower or "exceeds limit" in lower or "overflow" in lower:
        kind = "context_overflow"
    else:
        kind = "create_failed"
    return {"kind": kind, "diagnostic": stderr_text.strip()[:1000]}


def request_fingerprint(request: dict, artifact_digest: str) -> str:
    payload = {
        "artifact_digest": artifact_digest,
        "messages": request["messages"],
        "tools": request["tools"],
        "max_output_tokens": request["max_output_tokens"],
        "temperature": request["temperature"],
        "stop": request["stop"],
        "reasoning": request["reasoning"],
    }
    raw = json.dumps(payload, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(raw).hexdigest()


def validate_existing_meta(meta_path: Path, expected_meta: dict) -> None:
    if not meta_path.is_file():
        return
    saved = json.loads(meta_path.read_text(encoding="utf-8"))
    keys = (
        "arm_id", "model", "artifact_digest", "configured_context_limit",
        "max_output_tokens", "temperature", "reasoning_control", "reasoning", "stop",
    )
    mismatches = [k for k in keys if saved.get(k) != expected_meta.get(k)]
    if mismatches:
        raise RuntimeError(
            f"Refusing to resume {expected_meta['arm_id']}: meta.json mismatch on {mismatches}. "
            "Pass --overwrite or use a separate --out directory."
        )


def validate_existing_receipt(
    receipt_path: Path,
    arm: ArmSpec,
    artifact_digest: str,
    track: str,
    item_id: str,
    expected_prompt_digest: str,
) -> None:
    rec = json.loads(receipt_path.read_text(encoding="utf-8"))
    if rec.get("arm_id") != arm.arm_id:
        raise RuntimeError(f"Receipt mismatch in {receipt_path}: arm_id={rec.get('arm_id')!r}")
    if rec.get("track") != track or rec.get("item_id") != item_id:
        raise RuntimeError(f"Receipt mismatch in {receipt_path}: item/track mismatch")
    if rec.get("artifact_digest") != artifact_digest:
        raise RuntimeError(
            f"Receipt digest mismatch in {receipt_path}: {rec.get('artifact_digest')} != {artifact_digest}"
        )
    if rec.get("temperature") is not None and rec.get("temperature") != arm.temperature:
        raise RuntimeError(
            f"Receipt temperature mismatch in {receipt_path}: {rec.get('temperature')} != {arm.temperature}"
        )
    if "prompt_digest" in rec and rec["prompt_digest"] != expected_prompt_digest:
        raise RuntimeError(
            f"Receipt prompt_digest mismatch in {receipt_path}: {rec['prompt_digest']} != {expected_prompt_digest}"
        )


def run_one_item(
    clatterforge: str,
    state_dir: Path,
    config_path: Path,
    tmp_req_path: Path,
    arm: ArmSpec,
    artifact_digest: str,
    track: str,
    item: dict,
    deadline_ms: int,
    prompt_digest: str | None = None,
) -> dict:
    request = {
        "schema_version": 1,
        "messages": build_messages(track, item),
        "tools": "disabled",
        "require_tool": False,
        "require_tested": False,
        "max_output_tokens": arm.max_output_tokens,
        "temperature": arm.temperature,
        "stop": list(arm.stop),
        "deadline_ms": deadline_ms,
        "reasoning": arm.reasoning,
    }
    if prompt_digest is None:
        prompt_digest = request_fingerprint(request, artifact_digest)
    tmp_req_path.write_text(json.dumps(request, ensure_ascii=False), encoding="utf-8")

    t0 = time.perf_counter()
    create_proc = subprocess.run(
        [
            clatterforge,
            "--state",
            str(state_dir),
            "inference-create",
            "--config",
            str(config_path),
            "--request",
            str(tmp_req_path),
            "--target",
            arm.arm_id,
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if create_proc.returncode != 0:
        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 1)
        return {
            "item_id": item["id"],
            "arm_id": arm.arm_id,
            "track": track,
            "temperature": arm.temperature,
            "prompt_digest": prompt_digest,
            "job_id": None,
            "revision": None,
            "status": "failed",
            "request_digest": None,
            "artifact_digest": artifact_digest,
            "resolved_model": arm.model,
            "answer": "",
            "reasoning": "",
            "reasoning_bytes": 0,
            "client_duration_ms": elapsed_ms,
            "usage": {},
            "terminal_events": [],
            "failure": classify_create_failure(create_proc.stderr or create_proc.stdout),
        }

    prepared = json.loads(create_proc.stdout)
    run_proc = subprocess.run(
        [
            clatterforge,
            "--state",
            str(state_dir),
            "inference-run",
            prepared["id"],
            "--revision",
            str(prepared["revision"]),
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 1)

    if run_proc.stdout.strip():
        result = json.loads(run_proc.stdout)
        generations = result.get("generations") or []
        gen = generations[-1] if generations else {}
        reas = gen.get("reasoning") or ""
        return {
            "item_id": item["id"],
            "arm_id": arm.arm_id,
            "track": track,
            "temperature": arm.temperature,
            "prompt_digest": prompt_digest,
            "job_id": result.get("id"),
            "revision": result.get("revision"),
            "status": result.get("status"),
            "request_digest": gen.get("request_digest"),
            "artifact_digest": artifact_digest,
            "resolved_model": (gen.get("resolved") or {}).get("model", arm.model),
            "answer": gen.get("text") or "",
            "reasoning": reas,
            "reasoning_bytes": len(reas.encode("utf-8")),
            "client_duration_ms": gen.get("client_duration_ms") or elapsed_ms,
            "usage": gen.get("usage") or {},
            "terminal_events": gen.get("terminal_events") or [],
            "failure": result.get("failure"),
        }

    return {
        "item_id": item["id"],
        "arm_id": arm.arm_id,
        "track": track,
        "temperature": arm.temperature,
        "prompt_digest": prompt_digest,
        "job_id": prepared.get("id"),
        "revision": prepared.get("revision"),
        "status": "failed",
        "request_digest": None,
        "artifact_digest": artifact_digest,
        "resolved_model": arm.model,
        "answer": "",
        "reasoning": "",
        "reasoning_bytes": 0,
        "client_duration_ms": elapsed_ms,
        "usage": {},
        "terminal_events": [],
        "failure": {
            "kind": "run_failed",
            "diagnostic": (run_proc.stderr or f"exit {run_proc.returncode}").strip()[:1000],
        },
    }


def load_jsonl(path: Path) -> list[dict]:
    return [
        json.loads(line)
        for line in path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--clatterforge",
        type=Path,
        default=Path("target/release/clatterforge.exe"),
        help="Path to clatterforge binary",
    )
    parser.add_argument("--endpoint", default="http://127.0.0.1:11434/")
    parser.add_argument("--datasets", type=Path, default=Path(".clatterforge/medgemma2-eval/datasets"))
    parser.add_argument("--out", type=Path, default=Path(".clatterforge/medgemma2-eval/runs"))
    parser.add_argument("--split", choices=("sample", "full"), default="sample")
    parser.add_argument("--limit", type=int, default=0, help="Max items per (arm, track); 0 = all")
    parser.add_argument("--deadline-ms", type=int, default=120000)
    parser.add_argument("--models", nargs="*", help="Filter by arm_id")
    parser.add_argument("--tracks", nargs="*", choices=("medqa", "medcalc", "pubmedqa"))
    parser.add_argument("--thinking-ablation", action="store_true")
    parser.add_argument("--ablation-all-tracks", action="store_true")
    parser.add_argument("--overwrite", action="store_true")
    args = parser.parse_args()

    exe = str(args.clatterforge.resolve())
    datasets_dir = args.datasets.resolve()
    runs_dir = args.out.resolve()
    runs_dir.mkdir(parents=True, exist_ok=True)
    eval_root = runs_dir.parent
    admission_db = (eval_root / "inference-admission.sqlite").resolve()
    state_root = (eval_root / "state").resolve()

    manifest = json.loads((datasets_dir / "manifest.json").read_text(encoding="utf-8"))
    dataset_items: dict[str, list[dict]] = {}
    for track, info in manifest["tracks"].items():
        items = load_jsonl(datasets_dir / info[f"{args.split}_file"])
        if args.limit > 0:
            items = items[: args.limit]
        dataset_items[track] = items

    arms = list(CORE_ARMS)
    if args.thinking_ablation:
        for ab in ABLATION_ARMS:
            if args.ablation_all_tracks:
                arms.append(
                    ArmSpec(
                        ab.arm_id, ab.model, ab.category, ab.context_limit,
                        ab.max_output_tokens, ab.temperature, ab.reasoning_control,
                        ab.reasoning, ab.stop, ("medqa", "medcalc", "pubmedqa"), True,
                    )
                )
            else:
                arms.append(ab)

    if args.models:
        wanted = set(args.models)
        arms = [a for a in arms if a.arm_id in wanted]

    tags = fetch_ollama_tags(args.endpoint)
    show_cache: dict[str, dict] = {}

    t_all = time.perf_counter()
    for arm in arms:
        tag_info = resolve_tag(arm.model, tags)
        digest = tag_info["digest"]
        details = tag_info.get("details", {})
        if arm.model not in show_cache:
            show_cache[arm.model] = inspect_ollama_show(arm.model)

        arm_dir = runs_dir / arm.arm_id
        arm_dir.mkdir(parents=True, exist_ok=True)
        cfg = {
            "schema_version": 1,
            "default_target": arm.arm_id,
            "hardware_id": "local-eval-gpu",
            "admission_db": str(admission_db),
            "max_active_per_resource": 1,
            "registry_max_age_ms": 604800000,
            "fallback_before_dispatch": False,
            "targets": [
                {
                    "id": arm.arm_id,
                    "provider": "ollama",
                    "endpoint": args.endpoint,
                    "model": tag_info["name"],
                    "expected_artifact_digest": digest,
                    "context_limit": arm.context_limit,
                    "output_limit": arm.max_output_tokens,
                    "capabilities": {
                        "streaming": True,
                        "tools": False,
                        "required_tool_choice": False,
                        "parallel_tools": False,
                        "structured_output": False,
                        "media": False,
                        "reasoning_control": arm.reasoning_control,
                    },
                    "capability_source": "inspected via /api/tags and ollama show",
                    "priority": 0,
                    "resource_id": "local-gpu0",
                }
            ],
        }
        cfg_path = arm_dir / "config.json"
        cfg_path.write_text(json.dumps(cfg, indent=2) + "\n", encoding="utf-8")

        meta = {
            "arm_id": arm.arm_id,
            "model": tag_info["name"],
            "category": arm.category,
            "is_ablation": arm.is_ablation,
            "artifact_digest": digest,
            "family": details.get("family"),
            "parameter_size": details.get("parameter_size"),
            "quantization_level": details.get("quantization_level"),
            "native_context_length": details.get("context_length"),
            "configured_context_limit": arm.context_limit,
            "max_output_tokens": arm.max_output_tokens,
            "temperature": arm.temperature,
            "reasoning_control": arm.reasoning_control,
            "reasoning": arm.reasoning,
            "stop": list(arm.stop),
            "ollama_capabilities": tag_info.get("capabilities", []),
            "ollama_show": show_cache[arm.model],
        }
        meta_path = arm_dir / "meta.json"
        if not args.overwrite:
            validate_existing_meta(meta_path, meta)
        meta_path.write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")

        arm_state_dir = state_root / arm.arm_id
        tmp_req_path = arm_dir / "_tmp_req.json"
        active_tracks = [t for t in arm.tracks if not args.tracks or t in args.tracks]

        for track in active_tracks:
            items = dataset_items[track]
            track_dir = arm_dir / track
            track_dir.mkdir(parents=True, exist_ok=True)
            t_track = time.perf_counter()
            ran = skipped = failed = 0
            for idx, item in enumerate(items, start=1):
                out_path = track_dir / f"{item['id']}.json"
                expected_req = {
                    "schema_version": 1,
                    "messages": build_messages(track, item),
                    "tools": "disabled",
                    "require_tool": False,
                    "require_tested": False,
                    "max_output_tokens": arm.max_output_tokens,
                    "temperature": arm.temperature,
                    "stop": list(arm.stop),
                    "deadline_ms": args.deadline_ms,
                    "reasoning": arm.reasoning,
                }
                expected_prompt_digest = request_fingerprint(expected_req, digest)
                if out_path.is_file() and not args.overwrite:
                    validate_existing_receipt(
                        out_path, arm, digest, track, item["id"], expected_prompt_digest
                    )
                    skipped += 1
                    continue
                try:
                    rec = run_one_item(
                        exe,
                        arm_state_dir,
                        cfg_path,
                        tmp_req_path,
                        arm,
                        digest,
                        track,
                        item,
                        args.deadline_ms,
                        prompt_digest=expected_prompt_digest,
                    )
                except Exception as exc:
                    rec = {
                        "item_id": item["id"],
                        "arm_id": arm.arm_id,
                        "track": track,
                        "temperature": arm.temperature,
                        "prompt_digest": expected_prompt_digest,
                        "job_id": None,
                        "revision": None,
                        "status": "failed",
                        "request_digest": None,
                        "artifact_digest": digest,
                        "resolved_model": arm.model,
                        "answer": "",
                        "reasoning": "",
                        "reasoning_bytes": 0,
                        "client_duration_ms": 0.0,
                        "usage": {},
                        "terminal_events": [],
                        "failure": {
                            "kind": "harness_error",
                            "diagnostic": f"{type(exc).__name__}: {exc}"[:1000],
                        },
                    }
                out_path.write_text(json.dumps(rec, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
                ran += 1
                if rec["status"] != "completed":
                    failed += 1
                if ran % 25 == 0 or idx == len(items):
                    elapsed = time.perf_counter() - t_track
                    stamp = time.strftime("%H:%M:%S")
                    print(
                        f"[{stamp}] [{arm.arm_id} / {track}] {idx}/{len(items)} "
                        f"(ran={ran}, skipped={skipped}, failed={failed}, elapsed={elapsed:.1f}s)",
                        flush=True,
                    )

        if tmp_req_path.exists():
            tmp_req_path.unlink()

    print(f"All requested arms finished in {time.perf_counter() - t_all:.1f}s")


if __name__ == "__main__":
    main()
