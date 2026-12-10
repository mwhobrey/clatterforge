# MedGemma 2 Local Verification Benchmark

Reproducible, digest-pinned local evaluation of **MedGemma 2** (`26b` and `e4b`) against medical and non-medical open-weight models using **Clatterforge Direct Inference** (`clatterforge inference-create` / `inference-run`) and local Ollama weights.

## Scope and disclaimers

- **Text-only quantized local weights:** Evaluates local Ollama models (`Q4_K_M` / default library quantizations) through Clatterforge's text-only `direct v1` inference path (`temperature: 1.0` Modelfile default for thinking-ON arms to avoid greedy reasoning loops; `temperature: 0.0` for non-thinking arms; `tools: disabled`; SHA-256 `expected_artifact_digest` pinned).
- **Explicitly excluded:** Does **not** evaluate MedGemma 2's 2D/3D medical imaging, video, or audio modalities (`direct v1` enforces `!capabilities.media`), nor multi-turn FHIR/SQL/MCP agent loops (`direct v1` does not grant external tools).
- **Not clinical validation:** All tracks use public research benchmarks (`MedQA`, `MedCalc-Bench v1.2`, `PubMedQA`). Outputs are not medical advice or diagnostic validation.
- **Model licenses:** Clatterforge is Apache-2.0. Model weights remain governed by their own licenses (including Google's **HAI-DEF Terms of Use** for MedGemma models).

## What is included

- `prepare_datasets.py` — Downloads and freezes public splits into `.clatterforge/medgemma2-eval/datasets/` with deterministic `seed=20261209` and SHA-256 `manifest.json` (Python 3.12 stdlib only).
- `run_eval.py` — Inspects local Ollama tags/digests, builds pinned Clatterforge target configs, runs sequential inference jobs (`inference-create` + `inference-run`) with per-item checkpointing, and records receipts.
- `score_eval.py` — Independently scores receipts against frozen ground truth, separating **process completion**, **strict format compliance**, and **ground-truth accuracy** (with 95% Wilson CIs and exact two-sided McNemar paired tests).
- `export_bundle.py` — Produces the sanitized peer-review archive under `site/downloads/medgemma2-eval/`.

## Quick re-run

From the repository root after pulling the Ollama models and building `clatterforge`:

```powershell
cargo +1.90.0 build --release --locked
python examples/medgemma2-eval/prepare_datasets.py
python examples/medgemma2-eval/run_eval.py --thinking-ablation --ablation-all-tracks
python examples/medgemma2-eval/score_eval.py
```

For a quick calibration smoke test (5 items per track):

```powershell
python examples/medgemma2-eval/run_eval.py --limit 5 --thinking-ablation --ablation-all-tracks
python examples/medgemma2-eval/score_eval.py --limit 5
```
