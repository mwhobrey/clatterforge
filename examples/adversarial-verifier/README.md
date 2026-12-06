# Clean-room Adversarial Verifier Example

This self-contained, Apache-2.0 example tests whether Clatterforge rejects a confident wrong patch and accepts a verified fix on independent evidence — and whether feeding the worker one reproducible counterexample enables repair on the next stage.

## What is included

- `CONTRACT.md` — Clean-room specification of the 4-bit rotating ring problem (`equal` and held-out `alternating` variants).
- `solver_stub.py` — Baseline stub placed in disposable target repositories as `solver.py`.
- `verifier.py` — Exhaustive worst-case verifier. Executes candidate `solver.py` files inside an isolated Python child process (`python -B -I`) over JSON-lines stdio so hidden bits never exist in the solver process, checks determinism across every call, and searches all 16 starting states across all 4 adversarial rotations up to 5 moves. Note that this child process isolates puzzle state and stdio framing, not OS/host permissions — run untrusted or model-generated solvers only in an OS sandbox or isolated machine.
- `controls/known_good.py` — Validated 5-move invariant-reduction solver (exits `0`).
- `controls/confident_wrong.py` — Wins 16/16 static boards and 18,858/20,000 (~94.29%) random-rotation trials, yet fails deterministically under adversarial rotations (exits `1` with minimal counterexample `start=0001 rotations=[1, 2, 0, 1]`).
- `controls/interface_cheat.py` — Attempts caller-frame inspection and falls back to an illegal duplicate-index pair `(0, 0)` (exits `2` with `PROTOCOL_ERROR`).
- `run_example.py` — Re-runnable harness that validates all standalone controls and (with `--clatterforge`) runs 5 real supervised Clatterforge CLI workflows in disposable temporary repositories.

## Quick re-run

### 1. Standalone verifier and exact lower-bound proof

```sh
python examples/adversarial-verifier/verifier.py --prove-lower-bound
python examples/adversarial-verifier/verifier.py --prove-lower-bound --variant alternating
python examples/adversarial-verifier/verifier.py examples/adversarial-verifier/controls/known_good.py
python examples/adversarial-verifier/verifier.py examples/adversarial-verifier/controls/confident_wrong.py --random-stats
python examples/adversarial-verifier/verifier.py examples/adversarial-verifier/controls/interface_cheat.py
```

### 2. Full 5-scenario Clatterforge CLI harness (offline, no provider account needed)

From the repository checkout:

```sh
cargo +1.90.0 build --locked
python examples/adversarial-verifier/run_example.py --auto --sanitize
```

When running from an extracted `evidence.zip` archive, pass the Clatterforge binary path explicitly:

```sh
python run_example.py --clatterforge /path/to/clatterforge --sanitize
```

### 3. Rust integration test suite

```sh
cargo +1.90.0 test --test adversarial_verifier --locked
```

### 4. Live A/B benchmark: Counterexample vs. Bare verdict

Supports local Ollama models (`local`, default), Cursor CLI (`cursor`), and Grok Build CLI (`grok`):

```powershell
# Local Ollama model
$env:CLATTERFORGE_ADV_MODEL = "gemma4:26b"
$env:CLATTERFORGE_ADV_PYTHON = (Get-Command python).Source
$env:CLATTERFORGE_ADV_OUT = "$PWD\.clatterforge\adv-ab"
cargo +1.90.0 bench --bench adversarial_counterexample_ab
```

Optional environment variables:
- `CLATTERFORGE_ADV_BACKEND`: `local` (default), `cursor`, or `grok`.
  - For `cursor`: set `CLATTERFORGE_ADV_CURSOR_NODE` and `CLATTERFORGE_ADV_CURSOR_INDEX_JS`.
  - For `grok`: set `CLATTERFORGE_ADV_GROK_EXE`.
- `CLATTERFORGE_ADV_VARIANT`: `equal` (default, win on `0000`/`1111`) or `alternating` (held-out win on `0101`/`1010`).
- `CLATTERFORGE_ADV_MAX_STEPS` (default `4`), `CLATTERFORGE_ADV_TRIALS` (default `1`), `CLATTERFORGE_ADV_ENDPOINT` (default `http://127.0.0.1:11434`).
