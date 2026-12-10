"""Download and freeze deterministic medical benchmark splits for Clatterforge evals.

Uses Python 3.12 stdlib only so any peer reviewer can reproduce the exact item
selection and verify SHA-256 checksums without third-party packages.

Tracks:
1. MedQA (USMLE 4-options): GBaker/MedQA-USMLE-4-options test split (1,273 total -> 200 seeded)
2. MedCalc-Bench v1.2: ncbi/MedCalc-Bench-v1.2 test split (stratified -> 150 seeded)
3. PubMedQA (pqa_labeled official test split): qiaojin/PubMedQA / pubmedqa (500 total -> 200 seeded)
"""
from __future__ import annotations

import argparse
import csv
import hashlib
import io
import json
import random
import urllib.request
from collections import defaultdict
from pathlib import Path

SEED = 20261209

MEDQA_URL = (
    "https://huggingface.co/datasets/GBaker/MedQA-USMLE-4-options/"
    "resolve/main/phrases_no_exclude_test.jsonl"
)
MEDCALC_URL = (
    "https://huggingface.co/datasets/ncbi/MedCalc-Bench-v1.2/"
    "resolve/main/test_data_11_18_final.csv"
)
PUBMEDQA_DATA_URL = (
    "https://raw.githubusercontent.com/pubmedqa/pubmedqa/master/data/ori_pqal.json"
)
PUBMEDQA_TEST_URL = (
    "https://raw.githubusercontent.com/pubmedqa/pubmedqa/master/data/test_ground_truth.json"
)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def fetch_bytes(url: str, cache_path: Path, force: bool = False) -> bytes:
    if cache_path.is_file() and not force:
        return cache_path.read_bytes()
    req = urllib.request.Request(url, headers={"User-Agent": "clatterforge-medgemma2-eval/1.0"})
    with urllib.request.urlopen(req, timeout=60) as resp:
        data = resp.read()
    cache_path.parent.mkdir(parents=True, exist_ok=True)
    cache_path.write_bytes(data)
    return data


def write_jsonl(path: Path, rows: list[dict]) -> str:
    path.parent.mkdir(parents=True, exist_ok=True)
    payload = "".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows).encode("utf-8")
    path.write_bytes(payload)
    return sha256_bytes(payload)


def prepare_medqa(raw_dir: Path, out_dir: Path, sample_n: int, seed: int, force: bool) -> dict:
    raw = fetch_bytes(MEDQA_URL, raw_dir / "medqa_test.jsonl", force=force)
    rows = []
    for idx, line in enumerate(raw.decode("utf-8").splitlines()):
        if not line.strip():
            continue
        item = json.loads(line)
        options = item["options"]
        assert set(options.keys()) >= {"A", "B", "C", "D"}, f"unexpected options at {idx}"
        ans = str(item["answer_idx"]).strip().upper()
        assert ans in {"A", "B", "C", "D"}, f"unexpected answer_idx {ans} at {idx}"
        rows.append({
            "id": f"medqa-{idx:04d}",
            "source_index": idx,
            "meta_info": item.get("meta_info", ""),
            "question": item["question"],
            "options": {k: options[k] for k in ("A", "B", "C", "D")},
            "answer_idx": ans,
        })
    assert len(rows) > 0, "MedQA rows empty"

    full_path = out_dir / "medqa_full.jsonl"
    full_sha = write_jsonl(full_path, rows)

    rng = random.Random(seed)
    chosen_indices = sorted(rng.sample(range(len(rows)), min(sample_n, len(rows))))
    sample_rows = [rows[i] for i in chosen_indices]
    sample_path = out_dir / "medqa_sample.jsonl"
    sample_sha = write_jsonl(sample_path, sample_rows)

    return {
        "track": "medqa",
        "source_url": MEDQA_URL,
        "raw_sha256": sha256_bytes(raw),
        "full_count": len(rows),
        "full_file": full_path.name,
        "full_sha256": full_sha,
        "sample_count": len(sample_rows),
        "sample_file": sample_path.name,
        "sample_sha256": sample_sha,
        "sample_ids": [r["id"] for r in sample_rows],
    }


def effective_medcalc_output_type(output_type: str, gt: str, lo: str, hi: str) -> str:
    if output_type == "date" and "week" in gt.lower():
        return "weeks_days"
    if output_type == "integer":
        for val in (gt, lo, hi):
            s = val.strip()
            if "." in s:
                return "decimal"
            try:
                int(s)
            except ValueError:
                return "decimal"
        return "integer"
    return output_type


def prepare_medcalc(raw_dir: Path, out_dir: Path, sample_n: int, seed: int, force: bool) -> dict:
    raw = fetch_bytes(MEDCALC_URL, raw_dir / "medcalc_test.csv", force=force)
    reader = csv.DictReader(io.StringIO(raw.decode("utf-8")))
    required_cols = {
        "Row Number", "Calculator ID", "Calculator Name", "Category",
        "Output Type", "Patient Note", "Question", "Ground Truth Answer",
        "Lower Limit", "Upper Limit",
    }
    assert reader.fieldnames and required_cols.issubset(set(reader.fieldnames)), (
        f"MedCalc missing columns: {reader.fieldnames}"
    )

    rows = []
    output_types = set()
    effective_output_types = set()
    categories = defaultdict(int)
    for row in reader:
        row_num = str(row["Row Number"]).strip()
        output_type = str(row["Output Type"]).strip()
        gt = str(row["Ground Truth Answer"]).strip()
        lo = str(row["Lower Limit"]).strip()
        hi = str(row["Upper Limit"]).strip()
        eff_type = effective_medcalc_output_type(output_type, gt, lo, hi)
        category = str(row["Category"]).strip()
        output_types.add(output_type)
        effective_output_types.add(eff_type)
        categories[category] += 1
        rows.append({
            "id": f"medcalc-{int(row_num):04d}" if row_num.isdigit() else f"medcalc-{row_num}",
            "row_number": row_num,
            "calculator_id": str(row["Calculator ID"]).strip(),
            "calculator_name": str(row["Calculator Name"]).strip(),
            "category": category,
            "output_type": output_type,
            "effective_output_type": eff_type,
            "note_id": str(row.get("Note ID", "")).strip(),
            "patient_note": row["Patient Note"],
            "question": row["Question"],
            "ground_truth_answer": gt,
            "lower_limit": lo,
            "upper_limit": hi,
        })
    assert len(rows) > 0, "MedCalc rows empty"

    full_path = out_dir / "medcalc_full.jsonl"
    full_sha = write_jsonl(full_path, rows)

    # Stratified sampling by (category, output_type) proportional to stratum size, deterministic.
    rng = random.Random(seed)
    by_stratum: dict[tuple[str, str], list[dict]] = defaultdict(list)
    for r in rows:
        by_stratum[(r["category"], r["output_type"])].append(r)

    target = min(sample_n, len(rows))
    selected: list[dict] = []
    remainders: list[tuple[float, tuple[str, str], list[dict]]] = []
    for key in sorted(by_stratum.keys()):
        bucket = list(by_stratum[key])
        rng.shuffle(bucket)
        exact = target * len(bucket) / len(rows)
        take = max(1, int(exact)) if target >= len(by_stratum) else int(exact)
        take = min(take, len(bucket))
        selected.extend(bucket[:take])
        if take < len(bucket):
            remainders.append((exact - take, key, bucket[take:]))

    # Adjust to hit exact target size using largest-remainder allocation across strata.
    if len(selected) < target:
        ordered = sorted(remainders, key=lambda x: (-x[0], x[1]))
        cursor = {key: 0 for _, key, _ in ordered}
        while len(selected) < target:
            progressed = False
            for _, key, rest in ordered:
                pos = cursor[key]
                if pos < len(rest):
                    selected.append(rest[pos])
                    cursor[key] = pos + 1
                    progressed = True
                    if len(selected) == target:
                        break
            if not progressed:
                break
    elif len(selected) > target:
        rng.shuffle(selected)
        selected = selected[:target]

    selected.sort(key=lambda r: r["id"])
    sample_path = out_dir / "medcalc_sample.jsonl"
    sample_sha = write_jsonl(sample_path, selected)

    return {
        "track": "medcalc",
        "source_url": MEDCALC_URL,
        "raw_sha256": sha256_bytes(raw),
        "full_count": len(rows),
        "output_types": sorted(output_types),
        "effective_output_types": sorted(effective_output_types),
        "categories": dict(sorted(categories.items())),
        "full_file": full_path.name,
        "full_sha256": full_sha,
        "sample_count": len(selected),
        "sample_file": sample_path.name,
        "sample_sha256": sample_sha,
        "sample_ids": [r["id"] for r in selected],
    }


def prepare_pubmedqa(raw_dir: Path, out_dir: Path, sample_n: int, seed: int, force: bool) -> dict:
    raw_data = fetch_bytes(PUBMEDQA_DATA_URL, raw_dir / "pubmedqa_ori_pqal.json", force=force)
    raw_test = fetch_bytes(PUBMEDQA_TEST_URL, raw_dir / "pubmedqa_test_ground_truth.json", force=force)
    data = json.loads(raw_data.decode("utf-8"))
    test_gt = json.loads(raw_test.decode("utf-8"))
    assert len(test_gt) > 0, "PubMedQA test_ground_truth empty"

    rows = []
    for pubid in sorted(test_gt.keys(), key=lambda x: int(x) if x.isdigit() else x):
        entry = data[pubid]
        decision = str(test_gt[pubid]).strip().lower()
        assert decision in {"yes", "no", "maybe"}, f"unexpected decision {decision} for {pubid}"
        assert str(entry["final_decision"]).strip().lower() == decision
        rows.append({
            "id": f"pubmedqa-{pubid}",
            "pubid": str(pubid),
            "question": entry["QUESTION"],
            "contexts": entry["CONTEXTS"],
            "labels": entry.get("LABELS", []),
            "final_decision": decision,
        })

    full_path = out_dir / "pubmedqa_full.jsonl"
    full_sha = write_jsonl(full_path, rows)

    rng = random.Random(seed)
    chosen_indices = sorted(rng.sample(range(len(rows)), min(sample_n, len(rows))))
    sample_rows = [rows[i] for i in chosen_indices]
    sample_path = out_dir / "pubmedqa_sample.jsonl"
    sample_sha = write_jsonl(sample_path, sample_rows)

    return {
        "track": "pubmedqa",
        "source_urls": [PUBMEDQA_DATA_URL, PUBMEDQA_TEST_URL],
        "raw_data_sha256": sha256_bytes(raw_data),
        "raw_test_sha256": sha256_bytes(raw_test),
        "full_count": len(rows),
        "full_file": full_path.name,
        "full_sha256": full_sha,
        "sample_count": len(sample_rows),
        "sample_file": sample_path.name,
        "sample_sha256": sample_sha,
        "sample_ids": [r["id"] for r in sample_rows],
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--out",
        type=Path,
        default=Path(".clatterforge/medgemma2-eval/datasets"),
        help="Output directory for frozen dataset splits and manifest.json",
    )
    parser.add_argument("--seed", type=int, default=SEED)
    parser.add_argument("--medqa-n", type=int, default=200)
    parser.add_argument("--medcalc-n", type=int, default=150)
    parser.add_argument("--pubmedqa-n", type=int, default=200)
    parser.add_argument("--force", action="store_true", help="Re-download raw sources")
    args = parser.parse_args()

    out_dir = args.out.resolve()
    raw_dir = out_dir / "raw"
    out_dir.mkdir(parents=True, exist_ok=True)

    tracks = {
        "medqa": prepare_medqa(raw_dir, out_dir, args.medqa_n, args.seed, args.force),
        "medcalc": prepare_medcalc(raw_dir, out_dir, args.medcalc_n, args.seed, args.force),
        "pubmedqa": prepare_pubmedqa(raw_dir, out_dir, args.pubmedqa_n, args.seed, args.force),
    }

    manifest = {
        "schema_version": 1,
        "seed": args.seed,
        "tracks": tracks,
    }
    manifest_path = out_dir / "manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"Wrote manifest to {manifest_path}")
    for name, info in tracks.items():
        print(
            f"  {name}: full={info['full_count']} ({info['full_sha256'][:12]}), "
            f"sample={info['sample_count']} ({info['sample_sha256'][:12]})"
        )


if __name__ == "__main__":
    main()
