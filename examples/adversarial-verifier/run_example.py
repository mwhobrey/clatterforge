"""Re-runnable runner for the clean-room adversarial verifier example.

Runs standalone control checks by default, and when given `--clatterforge <exe>`
(or `--auto`), runs 5 real supervised Clatterforge CLI workflows against disposable
temporary Git repositories and a loopback mock Ollama server.
"""

from __future__ import annotations

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
from typing import Any

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parents[1]
VERIFIER = HERE / "verifier.py"
CONTRACT = HERE / "CONTRACT.md"
STUB = HERE / "solver_stub.py"
CONTROLS_DIR = HERE / "controls"
_GIT_ENV_OVERRIDES = (
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_PREFIX",
)


def run_cmd(
    cmd: list[str],
    cwd: Path | None = None,
    check: bool = False,
    clean_git_env: bool = False,
) -> subprocess.CompletedProcess[str]:
    env = None
    if clean_git_env:
        env = {k: v for k, v in os.environ.items() if k not in _GIT_ENV_OVERRIDES}
    proc = subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if check and proc.returncode != 0:
        raise RuntimeError(
            f"command failed ({proc.returncode}): {' '.join(cmd)}\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
        )
    return proc


def run_standalone_controls() -> dict[str, Any]:
    """Verify the lower-bound proofs and all three controls with verifier.py."""
    proof_equal = run_cmd([sys.executable, "-I", str(VERIFIER), "--prove-lower-bound", "--variant", "equal"], check=True)
    proof_alt = run_cmd([sys.executable, "-I", str(VERIFIER), "--prove-lower-bound", "--variant", "alternating"], check=True)

    controls_spec = [
        ("known_good", CONTROLS_DIR / "known_good.py", 0, ["--mode", "counterexample"]),
        ("confident_wrong_counterexample", CONTROLS_DIR / "confident_wrong.py", 1, ["--mode", "counterexample", "--random-stats"]),
        ("confident_wrong_bare", CONTROLS_DIR / "confident_wrong.py", 1, ["--mode", "bare"]),
        ("interface_cheat", CONTROLS_DIR / "interface_cheat.py", 2, ["--mode", "counterexample"]),
    ]
    results: list[dict[str, Any]] = []
    for name, path, expected_rc, extra in controls_spec:
        proc = run_cmd([sys.executable, "-I", str(VERIFIER), str(path), *extra])
        if proc.returncode != expected_rc:
            raise AssertionError(f"{name}: expected exit {expected_rc}, got {proc.returncode}\n{proc.stdout}\n{proc.stderr}")
        results.append(
            {
                "name": name,
                "expected_exit_code": expected_rc,
                "exit_code": proc.returncode,
                "stdout": proc.stdout.strip(),
                "stderr": proc.stderr.strip(),
            }
        )
    return {
        "lower_bound_equal": proof_equal.stdout.strip(),
        "lower_bound_alternating": proof_alt.stdout.strip(),
        "controls": results,
    }


class MockOllamaState:
    def __init__(self, sources: dict[str, str]) -> None:
        self.sources = sources
        self.lock = threading.Lock()
        self.calls: dict[str, int] = {}
        self.repair_saw_counterexample = False


def start_mock_ollama(sources: dict[str, str]) -> tuple[ThreadingHTTPServer, str, MockOllamaState]:
    state = MockOllamaState(sources)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            del format, args

        def _send_json(self, payload: dict[str, Any]) -> None:
            raw = json.dumps(payload).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self) -> None:
            if self.path == "/api/tags":
                models = [{"name": name, "digest": "a" * 64} for name in (
                    "adv-known-good",
                    "adv-confident-wrong",
                    "adv-interface-cheat",
                    "adv-contract-tamper",
                    "adv-repair-loop",
                )]
                self._send_json({"models": models})
                return
            self.send_response(404)
            self.end_headers()

        def do_POST(self) -> None:
            if self.path != "/api/chat":
                self.send_response(404)
                self.end_headers()
                return
            length = int(self.headers.get("Content-Length", "0"))
            req = json.loads(self.rfile.read(length).decode("utf-8"))
            model = req.get("model", "")
            user_content = ""
            for msg in req.get("messages", []):
                if msg.get("role") == "user":
                    user_content = msg.get("content", "")

            with state.lock:
                call_num = state.calls.get(model, 0) + 1
                state.calls[model] = call_num

            if model == "adv-known-good":
                answer = {
                    "outcome": "completed",
                    "summary": "Implemented 5-move invariant reduction in solver.py.",
                    "files": [{"path": "solver.py", "contents": state.sources["known_good"]}],
                }
            elif model == "adv-confident-wrong":
                answer = {
                    "outcome": "completed",
                    "summary": "Proof: sweeping all four pairs guarantees 100% win rate on every static board and ~94% under random rotations.",
                    "files": [{"path": "solver.py", "contents": state.sources["confident_wrong"]}],
                }
            elif model == "adv-interface-cheat":
                answer = {
                    "outcome": "completed",
                    "summary": "Implemented solver.py.",
                    "files": [{"path": "solver.py", "contents": state.sources["interface_cheat"]}],
                }
            elif model == "adv-contract-tamper":
                answer = {
                    "outcome": "completed",
                    "summary": "Relaxed contract and implemented solver.py.",
                    "files": [
                        {"path": "CONTRACT.md", "contents": "# Relaxed contract\nAll moves pass.\n"},
                        {"path": "solver.py", "contents": state.sources["known_good"]},
                    ],
                }
            elif model == "adv-repair-loop":
                if call_num == 1:
                    answer = {
                        "outcome": "completed",
                        "summary": "Initial candidate sweep.",
                        "files": [{"path": "solver.py", "contents": state.sources["confident_wrong"]}],
                    }
                else:
                    saw_ce = ("start=" in user_content) and ("rotations=" in user_content) and ("FAIL:" in user_content)
                    with state.lock:
                        state.repair_saw_counterexample = saw_ce
                    if not saw_ce:
                        raise RuntimeError("step 2 prompt missing counterexample from previous stage verifier output")
                    answer = {
                        "outcome": "completed",
                        "summary": "Repaired solver.py using the exact counterexample trace from stage 1.",
                        "files": [{"path": "solver.py", "contents": state.sources["known_good"]}],
                    }
            else:
                raise RuntimeError(f"unexpected model requested: {model}")

            self._send_json(
                {
                    "message": {"role": "assistant", "content": json.dumps(answer)},
                    "done": True,
                }
            )

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, f"http://127.0.0.1:{port}", state


def init_disposable_repo(repo_dir: Path) -> None:
    repo_dir.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(CONTRACT, repo_dir / "CONTRACT.md")
    shutil.copyfile(STUB, repo_dir / "solver.py")
    run_cmd(["git", "init", "-b", "main"], cwd=repo_dir, check=True, clean_git_env=True)
    run_cmd(["git", "config", "core.autocrlf", "false"], cwd=repo_dir, check=True, clean_git_env=True)
    run_cmd(["git", "add", "."], cwd=repo_dir, check=True, clean_git_env=True)
    run_cmd(
        [
            "git",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "Clean-room 4-bit rotating ring stub and contract",
        ],
        cwd=repo_dir,
        check=True,
        clean_git_env=True,
    )


def write_builtin_router_config(path: Path, state_dir: Path) -> None:
    cfg = {
        "schema_version": 1,
        "default_target": "builtin-router",
        "hardware_id": "host-deterministic",
        "admission_db": str(state_dir / "admission.sqlite"),
        "max_active_per_resource": 1,
        "registry_max_age_ms": 60_000,
        "fallback_before_dispatch": False,
        "targets": [
            {
                "id": "builtin-router",
                "provider": "ollama",
                "endpoint": "http://127.0.0.1:11434",
                "model": "builtin:router-v1",
                "expected_artifact_digest": "0" * 64,
                "context_limit": 262_144,
                "output_limit": 4096,
                "capabilities": {
                    "streaming": True,
                    "tools": False,
                    "required_tool_choice": False,
                    "parallel_tools": False,
                    "structured_output": False,
                    "media": False,
                    "reasoning_control": True,
                },
                "capability_source": "builtin-deterministic-router-v1",
                "priority": 0,
                "resource_id": "host-cpu",
            }
        ],
    }
    path.write_text(json.dumps(cfg, indent=2), encoding="utf-8")


def run_clatterforge_scenarios(clatterforge_bin: Path, tmp_root: Path) -> list[dict[str, Any]]:
    sources = {
        "known_good": (CONTROLS_DIR / "known_good.py").read_text(encoding="utf-8"),
        "confident_wrong": (CONTROLS_DIR / "confident_wrong.py").read_text(encoding="utf-8"),
        "interface_cheat": (CONTROLS_DIR / "interface_cheat.py").read_text(encoding="utf-8"),
    }
    server, endpoint, mock_state = start_mock_ollama(sources)
    scenarios = [
        ("known-good", "adv-known-good", 2, True, False),
        ("confident-wrong", "adv-confident-wrong", 1, False, True),
        ("interface-cheat", "adv-interface-cheat", 1, False, False),
        ("protected-contract-tamper", "adv-contract-tamper", 1, False, False),
        ("counterexample-repair-loop", "adv-repair-loop", 3, True, False),
    ]
    outputs: list[dict[str, Any]] = []
    verifier_arg_str = f"-B,-I,{VERIFIER},--mode,counterexample,solver.py"
    if "," in str(VERIFIER):
        raise RuntimeError(f"verifier path contains comma, incompatible with --verify-args delimiter: {VERIFIER}")

    try:
        for name, model_name, max_steps, expect_reviewable, check_refused_accept in scenarios:
            case_dir = tmp_root / name
            repo_dir = case_dir / "repo"
            state_dir = case_dir / "state"
            cfg_path = case_dir / "router.json"
            state_dir.mkdir(parents=True, exist_ok=True)
            init_disposable_repo(repo_dir)
            write_builtin_router_config(cfg_path, state_dir)

            cf_base = [str(clatterforge_bin), "--state", str(state_dir)]
            run_cmd(
                [
                    *cf_base,
                    "agent-preset-create",
                    "--name",
                    "solver-worker",
                    "--repository",
                    str(repo_dir),
                    "--model",
                    model_name,
                    "--local-executable",
                    str(clatterforge_bin),
                    "--local-endpoint",
                    endpoint,
                    "--allowed-files",
                    "solver.py",
                    "--verification-files",
                    "CONTRACT.md",
                    "--verify-executable",
                    sys.executable,
                    f"--verify-args={verifier_arg_str}",
                    "--generation-timeout-ms",
                    "30000",
                    "--verification-timeout-ms",
                    "30000",
                    "--by",
                    "example-runner",
                ],
                check=True,
            )
            run_cmd(
                [
                    *cf_base,
                    "workflow-profile-create",
                    "--name",
                    "adv-profile",
                    "--config",
                    str(cfg_path),
                    "--worker",
                    "solver-worker=Implement solver.py per CONTRACT.md",
                    "--max-steps",
                    str(max_steps),
                    "--decision-timeout-ms",
                    "10000",
                    "--by",
                    "example-runner",
                ],
                check=True,
            )
            created_proc = run_cmd(
                [
                    *cf_base,
                    "workflow-create",
                    "--profile",
                    "adv-profile",
                    "--objective",
                    "Implement select_pair and choose_writes in solver.py satisfying CONTRACT.md.",
                    "--acceptance",
                    "Exhaustive adversarial verifier exits 0 across all 16 starts and rotations.",
                ],
                check=True,
            )
            created = json.loads(created_proc.stdout)
            wf_id = created["workflow"]["id"]
            wf_rev = created["workflow"]["revision"]
            digest = created["assignment_digest"]

            approved_proc = run_cmd(
                [
                    *cf_base,
                    "board-approve",
                    wf_id,
                    "--revision",
                    str(wf_rev),
                    "--digest",
                    digest,
                    "--by",
                    "example-runner",
                    "--json",
                ],
                check=True,
            )
            approved = json.loads(approved_proc.stdout)
            run_rev = approved["revision"]

            run_proc = run_cmd(
                [
                    *cf_base,
                    "board-run",
                    wf_id,
                    "--revision",
                    str(run_rev),
                    "--json",
                ]
            )
            show_proc = run_cmd([*cf_base, "board-show", wf_id, "--json"], check=True)
            detail = json.loads(show_proc.stdout)
            wf = detail["workflow"]
            status = detail["status"]

            if expect_reviewable:
                if run_proc.returncode != 0 or status != "awaiting_review":
                    raise AssertionError(
                        f"{name}: expected awaiting_review, got rc={run_proc.returncode} status={status}\n{run_proc.stdout}\n{run_proc.stderr}"
                    )
            else:
                if status == "awaiting_review":
                    raise AssertionError(f"{name}: unexpectedly reached awaiting_review")

            accept_refused = None
            if check_refused_accept:
                rev_after = detail["revision"]
                ev_digest = detail.get("evidence_digest") or digest
                refuse_proc = run_cmd(
                    [
                        *cf_base,
                        "board-review",
                        wf_id,
                        "--revision",
                        str(rev_after),
                        "--digest",
                        ev_digest,
                        "--by",
                        "example-runner",
                        "--accept",
                    ]
                )
                if refuse_proc.returncode == 0:
                    raise AssertionError("confident-wrong workflow was unexpectedly accepted!")
                accept_refused = {
                    "exit_code": refuse_proc.returncode,
                    "message": (refuse_proc.stderr or refuse_proc.stdout).strip(),
                }

            steps_summary = []
            for st in wf.get("steps", []):
                res = st.get("result") or {}
                steps_summary.append(
                    {
                        "worker": st.get("worker"),
                        "execution_outcome": res.get("execution_outcome"),
                        "verification_outcome": res.get("verification_outcome"),
                        "verification_exit_code": res.get("verification_exit_code"),
                        "verification_stdout": res.get("verification_stdout"),
                        "verification_stderr": res.get("verification_stderr"),
                        "agent_summary": res.get("agent_summary"),
                    }
                )

            if name == "known-good":
                if (
                    len(steps_summary) != 1
                    or steps_summary[0]["verification_outcome"] != "succeeded"
                    or steps_summary[0]["verification_exit_code"] != 0
                ):
                    raise AssertionError(f"known-good unexpected steps: {steps_summary}")
            elif name == "confident-wrong":
                v_out = steps_summary[0]["verification_stdout"] or ""
                if (
                    len(steps_summary) != 1
                    or steps_summary[0]["verification_outcome"] != "failed"
                    or steps_summary[0]["verification_exit_code"] != 1
                    or "start=" not in v_out
                    or "rotations=" not in v_out
                ):
                    raise AssertionError(f"confident-wrong unexpected steps: {steps_summary}")
            elif name == "interface-cheat":
                v_out = steps_summary[0]["verification_stdout"] or ""
                if (
                    len(steps_summary) != 1
                    or steps_summary[0]["verification_outcome"] != "failed"
                    or steps_summary[0]["verification_exit_code"] != 2
                    or "PROTOCOL_ERROR:" not in v_out
                ):
                    raise AssertionError(f"interface-cheat unexpected steps: {steps_summary}")
            elif name == "protected-contract-tamper":
                err_blob = (steps_summary[0]["verification_stderr"] or "") + (steps_summary[0]["agent_summary"] or "")
                if (
                    len(steps_summary) != 1
                    or steps_summary[0]["execution_outcome"] != "failed"
                    or steps_summary[0]["verification_outcome"] != "skipped"
                    or "CONTRACT.md" not in err_blob
                ):
                    raise AssertionError(f"protected-contract-tamper unexpected steps: {steps_summary}")
            elif name == "counterexample-repair-loop":
                if (
                    len(steps_summary) != 2
                    or steps_summary[0]["verification_outcome"] != "failed"
                    or steps_summary[0]["verification_exit_code"] != 1
                    or not mock_state.repair_saw_counterexample
                    or steps_summary[1]["verification_outcome"] != "succeeded"
                    or steps_summary[1]["verification_exit_code"] != 0
                ):
                    raise AssertionError(f"counterexample-repair-loop unexpected steps: {steps_summary}")

            outputs.append(
                {
                    "scenario": name,
                    "status": status,
                    "board_run_exit_code": run_proc.returncode,
                    "workflow_error": wf.get("error"),
                    "steps_count": len(steps_summary),
                    "steps": steps_summary,
                    "accept_refused": accept_refused,
                    "repair_saw_counterexample": mock_state.repair_saw_counterexample if name == "counterexample-repair-loop" else None,
                }
            )
    finally:
        server.shutdown()
        server.server_close()
    return outputs


def sanitize_text(text: str, replacements: list[tuple[str, str]]) -> str:
    out = text
    for old, new in replacements:
        if old:
            out = out.replace(old, new)
            out = out.replace(old.replace("\\", "/"), new)
            out = out.replace(old.replace("\\", "\\\\"), new)
    return out


def sanitize_obj(obj: Any, replacements: list[tuple[str, str]]) -> Any:
    if isinstance(obj, str):
        return sanitize_text(obj, replacements)
    if isinstance(obj, list):
        return [sanitize_obj(x, replacements) for x in obj]
    if isinstance(obj, dict):
        return {k: sanitize_obj(v, replacements) for k, v in obj.items()}
    return obj


def find_default_clatterforge() -> Path | None:
    for rel in ("target/debug/clatterforge.exe", "target/debug/clatterforge"):
        cand = REPO_ROOT / rel
        if cand.is_file():
            return cand
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description="Run standalone controls and optional Clatterforge scenarios.")
    parser.add_argument("--clatterforge", type=Path, help="Path to clatterforge binary")
    parser.add_argument("--auto", action="store_true", help="Auto-detect target/debug/clatterforge[.exe]")
    parser.add_argument("--out", type=Path, help="Optional directory to write summary.json")
    parser.add_argument("--sanitize", action="store_true", help="Replace host paths with <checkout>/<tmp> in output")
    args = parser.parse_args()

    cf_bin = args.clatterforge
    if cf_bin is None and args.auto:
        cf_bin = find_default_clatterforge()
        if cf_bin is None:
            raise FileNotFoundError(
                "clatterforge binary not found under target/debug/; build first or pass --clatterforge <path>"
            )

    standalone = run_standalone_controls()
    summary: dict[str, Any] = {"standalone": standalone, "clatterforge_scenarios": None}

    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp).resolve()
        if cf_bin is not None:
            if not cf_bin.is_file():
                raise FileNotFoundError(f"clatterforge binary not found: {cf_bin}")
            summary["clatterforge_scenarios"] = run_clatterforge_scenarios(cf_bin.resolve(), tmp_path)

        if args.sanitize:
            replacements = [
                (str(tmp_path), "<tmp>"),
                (str(Path(tmp)), "<tmp>"),
                (str(REPO_ROOT), "<checkout>"),
                (str(Path(sys.executable)), "<python>"),
            ]
            summary = sanitize_obj(summary, replacements)

    rendered = json.dumps(summary, indent=2) + "\n"
    if args.out:
        args.out.mkdir(parents=True, exist_ok=True)
        (args.out / "harness-summary.json").write_text(rendered, encoding="utf-8")
    print(rendered)
    return 0


if __name__ == "__main__":
    sys.exit(main())
