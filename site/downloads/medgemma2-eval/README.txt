Clatterforge / MedGemma 2 local verification benchmark
Split: sample (seed 20261209)

Scope and disclaimer:
- Text-only evaluation on local Ollama Q4_K_M / quantized weights via Clatterforge
  Direct Inference (`clatterforge inference-create` / `inference-run`).
- Temperature policy: thinking-ON arms use Modelfile-default temperature=1.0 (to avoid
  greedy Q4_K_M thinking loops observed in pre-flight calibration at temp=0.0); non-thinking arms use temperature=0.0.
- Pre-flight calibration note: at temperature=0.0 with thinking=true, Gemma 4 / MedGemma 2
  frequently spun in self-verification loops until hitting the 4,096-token budget ceiling.
- Does NOT evaluate MedGemma 2 2D/3D imaging, video, audio, or multi-turn FHIR/SQL tool loops.
- Research / software verification benchmark only; NOT clinical or diagnostic validation.
- Model weights carry their respective licenses (e.g. Google HAI-DEF terms for MedGemma).

Quick re-run (from source checkout or extracted archive):
  python prepare_datasets.py --out ./datasets
  python run_eval.py --clatterforge /path/to/clatterforge --datasets ./datasets --out ./runs --thinking-ablation --ablation-all-tracks
  python score_eval.py --datasets ./datasets --runs ./runs --out ./results

Frozen dataset manifest checksums:
- medcalc: medcalc_sample.jsonl (150 items) sha256=f50f9a1b0490764b06373829b9a305817fced165f0fc35cd7a25d8d01cebd0f8
- medqa: medqa_sample.jsonl (200 items) sha256=53151176702fe03aa02da45905daac83aa9b9dd7c5d0276b2b91c51386915d71
- pubmedqa: pubmedqa_sample.jsonl (200 items) sha256=c2a5ce77a0d6b6a149015f12ac81ccc0de359cf6edc69596da2c356c4438d585

Summary accuracy (overall / completed / strict format):
  [medqa]
  - qwen3.8-27b: 95.5% (191/200, 95% CI 91.7-97.6%), completed=200/200, strict=200/200, med_ms=4937.5
  - gemma4-31b: 93.0% (186/200, 95% CI 88.6-95.8%), completed=195/200, strict=195/195, med_ms=6777.0
  - gemma4-26b-nothink: 91.0% (182/200, 95% CI 86.2-94.2%), completed=199/200, strict=199/199, med_ms=1225.0
  - medgemma2-26b-nothink: 90.5% (181/200, 95% CI 85.6-93.8%), completed=199/200, strict=199/199, med_ms=1476.0
  - medgemma2-26b: 88.5% (177/200, 95% CI 83.3-92.2%), completed=186/200, strict=185/186, med_ms=5466.5
  - medgemma-27b: 87.5% (175/200, 95% CI 82.2-91.4%), completed=199/200, strict=199/199, med_ms=5043.0
  - gpt-oss-20b: 85.5% (171/200, 95% CI 80.0-89.7%), completed=200/200, strict=159/200, med_ms=1253.0
  - gemma4-26b: 81.0% (162/200, 95% CI 75.0-85.8%), completed=165/200, strict=165/165, med_ms=5256.0
  - medgemma2-e4b-nothink: 79.5% (159/200, 95% CI 73.4-84.5%), completed=194/200, strict=194/194, med_ms=1652.0
  - gemma4-latest: 77.5% (155/200, 95% CI 71.2-82.7%), completed=200/200, strict=200/200, med_ms=4311.0
  - gemma4-latest-nothink: 72.5% (145/200, 95% CI 65.9-78.2%), completed=200/200, strict=200/200, med_ms=1902.0
  - medgemma2-e4b: 65.0% (130/200, 95% CI 58.2-71.3%), completed=142/200, strict=142/142, med_ms=8918.5
  - medllama2: 31.5% (63/200, 95% CI 25.5-38.2%), completed=195/200, strict=0/195, med_ms=480.0
  - meditron-7b: 0.0% (0/200, 95% CI 0.0-1.9%), completed=172/200, strict=0/172, med_ms=1105.0
  [medcalc]
  - qwen3.8-27b: 74.0% (111/150, 95% CI 66.4-80.4%), completed=148/150, strict=148/148, med_ms=4795.0
  - medgemma2-26b-nothink: 62.7% (94/150, 95% CI 54.7-70.0%), completed=149/150, strict=149/149, med_ms=1618.0
  - gemma4-26b-nothink: 60.7% (91/150, 95% CI 52.7-68.1%), completed=146/150, strict=146/146, med_ms=1312.0
  - gemma4-31b: 53.3% (80/150, 95% CI 45.4-61.1%), completed=121/150, strict=121/121, med_ms=13507.0
  - gpt-oss-20b: 52.0% (78/150, 95% CI 44.1-59.8%), completed=150/150, strict=146/150, med_ms=1820.5
  - medgemma-27b: 46.7% (70/150, 95% CI 38.9-54.6%), completed=140/150, strict=139/140, med_ms=5721.5
  - medgemma2-26b: 44.7% (67/150, 95% CI 36.9-52.7%), completed=83/150, strict=83/83, med_ms=9645.0
  - gemma4-26b: 38.0% (57/150, 95% CI 30.6-46.0%), completed=64/150, strict=64/64, med_ms=6630.5
  - medgemma2-e4b-nothink: 38.0% (57/150, 95% CI 30.6-46.0%), completed=126/150, strict=126/126, med_ms=1974.5
  - gemma4-latest: 32.0% (48/150, 95% CI 25.1-39.8%), completed=150/150, strict=150/150, med_ms=4318.5
  - medgemma2-e4b: 31.3% (47/150, 95% CI 24.4-39.1%), completed=60/150, strict=60/60, med_ms=10676.0
  - gemma4-latest-nothink: 28.0% (42/150, 95% CI 21.4-35.7%), completed=150/150, strict=150/150, med_ms=1534.5
  - medllama2: 5.3% (8/150, 95% CI 2.7-10.2%), completed=55/150, strict=6/55, med_ms=336.0
  - meditron-7b: 2.7% (4/150, 95% CI 1.0-6.7%), completed=49/150, strict=0/49, med_ms=386.0
  [pubmedqa]
  - gemma4-31b: 75.5% (151/200, 95% CI 69.1-80.9%), completed=200/200, strict=200/200, med_ms=3239.5
  - medgemma2-26b-nothink: 72.0% (144/200, 95% CI 65.4-77.8%), completed=200/200, strict=200/200, med_ms=649.5
  - medgemma2-26b: 69.5% (139/200, 95% CI 62.8-75.5%), completed=196/200, strict=196/196, med_ms=2606.5
  - gemma4-latest-nothink: 69.0% (138/200, 95% CI 62.3-75.0%), completed=200/200, strict=200/200, med_ms=372.5
  - qwen3.8-27b: 69.0% (138/200, 95% CI 62.3-75.0%), completed=200/200, strict=200/200, med_ms=2555.0
  - medgemma2-e4b: 68.5% (137/200, 95% CI 61.8-74.5%), completed=196/200, strict=196/196, med_ms=2765.5
  - gemma4-26b: 68.0% (136/200, 95% CI 61.3-74.1%), completed=196/200, strict=196/196, med_ms=2123.5
  - medgemma2-e4b-nothink: 68.0% (136/200, 95% CI 61.3-74.1%), completed=200/200, strict=200/200, med_ms=547.5
  - gemma4-latest: 67.0% (134/200, 95% CI 60.2-73.1%), completed=200/200, strict=200/200, med_ms=2202.5
  - gpt-oss-20b: 64.5% (129/200, 95% CI 57.6-70.8%), completed=200/200, strict=195/200, med_ms=612.0
  - gemma4-26b-nothink: 63.5% (127/200, 95% CI 56.6-69.9%), completed=200/200, strict=200/200, med_ms=479.0
  - medgemma-27b: 63.0% (126/200, 95% CI 56.1-69.4%), completed=200/200, strict=200/200, med_ms=1618.0
  - medllama2: 45.5% (91/200, 95% CI 38.8-52.4%), completed=199/200, strict=0/199, med_ms=401.0
  - meditron-7b: 0.0% (0/200, 95% CI 0.0-1.9%), completed=163/200, strict=0/163, med_ms=1642.0

Public export: host-specific paths replaced with <checkout>, <state>, and <home>.
SHA256SUMS.txt covers README.txt and evidence.zip.
