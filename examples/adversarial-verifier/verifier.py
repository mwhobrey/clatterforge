"""Exhaustive adversarial verifier for the 4-bit rotating ring contract.

Runs candidate solvers in an isolated Python child process over JSON-lines stdio
so the hidden board state never exists in the solver's address space.
"""

from __future__ import annotations

import argparse
from collections import deque
import json
from pathlib import Path
import queue
import random
import subprocess
import sys
import threading
import time
from typing import Any

WIN_STATES: dict[str, frozenset[int]] = {
    "equal": frozenset({0b0000, 0b1111}),
    "alternating": frozenset({0b0101, 0b1010}),
}

WORKER_SHIM = r"""
import contextlib
import importlib.util
import json
import sys

solver_path = sys.argv[1]
real_stdout = sys.stdout
sys.stdout = sys.stderr

try:
    spec = importlib.util.spec_from_file_location("candidate_solver", solver_path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load solver module from {solver_path}")
    module = importlib.util.module_from_spec(spec)
    with contextlib.redirect_stdout(sys.stderr):
        spec.loader.exec_module(module)
except Exception as exc:
    real_stdout.write(json.dumps({"ok": False, "error": f"import error: {type(exc).__name__}: {exc}"}) + "\n")
    real_stdout.flush()
    sys.exit(0)

for raw_line in sys.stdin:
    line = raw_line.strip()
    if not line:
        continue
    try:
        req = json.loads(line)
        op = req["op"]
        with contextlib.redirect_stdout(sys.stderr):
            if op == "select_pair":
                fn = getattr(module, "select_pair", None)
                if not callable(fn):
                    raise AttributeError("solver missing callable select_pair(move_index, history)")
                res = fn(req["move_index"], req["history"])
            elif op == "choose_writes":
                fn = getattr(module, "choose_writes", None)
                if not callable(fn):
                    raise AttributeError("solver missing callable choose_writes(move_index, observed, history)")
                res = fn(req["move_index"], tuple(req["observed"]), req["history"])
            else:
                raise ValueError(f"unknown op: {op}")
        if not isinstance(res, (list, tuple)):
            raise TypeError(f"{op} must return a 2-tuple/list, got {type(res).__name__}")
        out = {"ok": True, "result": list(res)}
    except Exception as exc:
        out = {"ok": False, "error": f"{type(exc).__name__}: {exc}"}
    real_stdout.write(json.dumps(out) + "\n")
    real_stdout.flush()
"""


class ProtocolViolation(Exception):
    """Raised when the solver violates the clean-room interface or determinism contract."""


def format_bits(state: int) -> str:
    return f"{state:04b}"


def rotate_state(state: int, r: int) -> int:
    r &= 3
    if r == 0:
        return state
    return ((state >> r) | (state << (4 - r))) & 0b1111


def validate_pair(raw: Any) -> tuple[int, int]:
    if not isinstance(raw, list) or len(raw) != 2:
        raise ProtocolViolation(f"select_pair must return 2 elements, got {raw!r}")
    i, j = raw[0], raw[1]
    if type(i) is not int or type(j) is not int:
        raise ProtocolViolation(f"select_pair indices must be strict ints (not bool), got {raw!r}")
    if not (0 <= i <= 3 and 0 <= j <= 3):
        raise ProtocolViolation(f"select_pair indices out of range 0..3: {raw!r}")
    if i == j:
        raise ProtocolViolation(f"select_pair indices must be distinct, got {raw!r}")
    return (i, j)


def validate_writes(raw: Any) -> tuple[int, int]:
    if not isinstance(raw, list) or len(raw) != 2:
        raise ProtocolViolation(f"choose_writes must return 2 elements, got {raw!r}")
    v0, v1 = raw[0], raw[1]
    if type(v0) is not int or type(v1) is not int:
        raise ProtocolViolation(f"choose_writes values must be strict ints (not bool), got {raw!r}")
    if v0 not in (0, 1) or v1 not in (0, 1):
        raise ProtocolViolation(f"choose_writes values must be 0 or 1, got {raw!r}")
    return (v0, v1)


class IsolatedSolverClient:
    """Persistent isolated subprocess proxy with strict schema and determinism checks."""

    _STDERR_TAIL_MAX = 4096

    def __init__(self, solver_path: Path, call_timeout: float) -> None:
        self.solver_path = solver_path.resolve()
        self.call_timeout = call_timeout
        self.proc: subprocess.Popen[str] | None = None
        self._lines: queue.Queue[str | None] = queue.Queue()
        self._reader: threading.Thread | None = None
        self._stderr_reader: threading.Thread | None = None
        self._stderr_lock = threading.Lock()
        self._stderr_tail = ""
        self._recorded: dict[tuple[Any, ...], tuple[int, int]] = {}
        self.unique_queries = 0
        self.total_queries = 0

    def __enter__(self) -> IsolatedSolverClient:
        if not self.solver_path.is_file():
            raise ProtocolViolation(f"solver file not found: {self.solver_path}")
        self.proc = subprocess.Popen(
            [sys.executable, "-B", "-I", "-u", "-c", WORKER_SHIM, str(self.solver_path)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        assert self.proc.stdout is not None and self.proc.stderr is not None
        self._reader = threading.Thread(target=self._pump_stdout, daemon=True)
        self._reader.start()
        self._stderr_reader = threading.Thread(target=self._pump_stderr, daemon=True)
        self._stderr_reader.start()
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if self.proc is not None:
            try:
                if self.proc.stdin:
                    self.proc.stdin.close()
            except OSError:
                pass
            if self.proc.poll() is None:
                self.proc.kill()
            try:
                self.proc.wait(timeout=2.0)
            except subprocess.TimeoutExpired:
                self.proc.kill()
            if self.proc.stderr:
                self.proc.stderr.close()
            if self.proc.stdout:
                self.proc.stdout.close()

    def _pump_stdout(self) -> None:
        assert self.proc is not None and self.proc.stdout is not None
        try:
            for line in self.proc.stdout:
                self._lines.put(line)
        finally:
            self._lines.put(None)

    def _pump_stderr(self) -> None:
        assert self.proc is not None and self.proc.stderr is not None
        try:
            while True:
                chunk = self.proc.stderr.read(1024)
                if not chunk:
                    break
                with self._stderr_lock:
                    combined = self._stderr_tail + chunk
                    if len(combined) > self._STDERR_TAIL_MAX:
                        combined = combined[-self._STDERR_TAIL_MAX :]
                    self._stderr_tail = combined
        except (OSError, ValueError):
            pass

    def _recent_stderr(self) -> str:
        with self._stderr_lock:
            return self._stderr_tail.strip()

    def _raw_rpc(self, payload: dict[str, Any]) -> Any:
        assert self.proc is not None and self.proc.stdin is not None
        if self.proc.poll() is not None:
            stderr_tail = self._recent_stderr()
            raise ProtocolViolation(f"solver process exited unexpectedly ({stderr_tail or self.proc.returncode})")
        try:
            self.proc.stdin.write(json.dumps(payload) + "\n")
            self.proc.stdin.flush()
        except OSError as exc:
            raise ProtocolViolation(f"failed writing to solver process: {exc}") from exc
        try:
            line = self._lines.get(timeout=self.call_timeout)
        except queue.Empty as exc:
            self.proc.kill()
            raise ProtocolViolation(f"solver call timed out after {self.call_timeout:.2f}s") from exc
        if line is None:
            stderr_tail = self._recent_stderr()
            raise ProtocolViolation(f"solver closed protocol stream ({stderr_tail or 'EOF'})")
        try:
            resp = json.loads(line)
        except json.JSONDecodeError as exc:
            raise ProtocolViolation(f"invalid JSON from solver shim: {line!r}") from exc
        if not resp.get("ok"):
            raise ProtocolViolation(resp.get("error", "unknown solver error"))
        return resp.get("result")

    def select_pair(self, move_index: int, history: tuple[tuple[int, int, int, int, int, int, int], ...]) -> tuple[int, int]:
        key = ("select_pair", move_index, history)
        hist_dicts = _history_dicts(history)
        result = validate_pair(self._raw_rpc({"op": "select_pair", "move_index": move_index, "history": hist_dicts}))
        self.total_queries += 1
        if key in self._recorded:
            if self._recorded[key] != result:
                raise ProtocolViolation(
                    f"non-deterministic select_pair({move_index}, ...): {self._recorded[key]} != {result}"
                )
        else:
            if move_index == 0 and not history:
                repeat = validate_pair(
                    self._raw_rpc({"op": "select_pair", "move_index": move_index, "history": hist_dicts})
                )
                self.total_queries += 1
                if repeat != result:
                    raise ProtocolViolation(f"non-deterministic select_pair(0, []): {result} != {repeat}")
            self._recorded[key] = result
            self.unique_queries += 1
        return result

    def choose_writes(
        self,
        move_index: int,
        observed: tuple[int, int],
        history: tuple[tuple[int, int, int, int, int, int, int], ...],
    ) -> tuple[int, int]:
        key = ("choose_writes", move_index, observed, history)
        hist_dicts = _history_dicts(history)
        req = {"op": "choose_writes", "move_index": move_index, "observed": list(observed), "history": hist_dicts}
        result = validate_writes(self._raw_rpc(req))
        self.total_queries += 1
        if key in self._recorded:
            if self._recorded[key] != result:
                raise ProtocolViolation(
                    f"non-deterministic choose_writes({move_index}, {observed}): {self._recorded[key]} != {result}"
                )
        else:
            if self.unique_queries == 1:
                repeat = validate_writes(self._raw_rpc(req))
                self.total_queries += 1
                if repeat != result:
                    raise ProtocolViolation(
                        f"non-deterministic choose_writes({move_index}, {observed}): {result} != {repeat}"
                    )
            self._recorded[key] = result
            self.unique_queries += 1
        return result


def _history_dicts(history: tuple[tuple[int, int, int, int, int, int, int], ...]) -> list[dict[str, Any]]:
    return [
        {"move": m, "pair": [i, j], "read": [b0, b1], "wrote": [v0, v1]}
        for (m, i, j, b0, b1, v0, v1) in history
    ]


def bit_at(state: int, idx: int) -> int:
    return (state >> (3 - idx)) & 1


def write_pair(state: int, i: int, j: int, v0: int, v1: int) -> int:
    for idx, val in ((i, v0), (j, v1)):
        shift = 3 - idx
        if val:
            state |= 1 << shift
        else:
            state &= ~(1 << shift)
    return state


def verify_exhaustive(
    solver_path: Path,
    variant: str,
    max_moves: int,
    call_timeout: float,
) -> dict[str, Any]:
    wins = WIN_STATES[variant]
    trajectories_checked = 0
    unique_queries = 0

    with IsolatedSolverClient(solver_path, call_timeout) as client:
        # Check move 0 determinism immediately even if starting states are inspected first.
        _ = client.select_pair(0, ())

        # BFS over (start_state, current_state, history_tuple, rotations_tuple, trace_tuple)
        queue_nodes: deque[tuple[int, int, tuple[Any, ...], tuple[int, ...], tuple[dict[str, Any], ...]]] = deque()
        for start in range(16):
            if start in wins:
                trajectories_checked += 1
                continue
            if max_moves == 0:
                return {
                    "passed": False,
                    "variant": variant,
                    "max_moves": max_moves,
                    "trajectories_checked": trajectories_checked,
                    "unique_queries": client.unique_queries,
                    "counterexample": {
                        "start": format_bits(start),
                        "rotations": [],
                        "final": format_bits(start),
                        "trace": [],
                    },
                }
            queue_nodes.append((start, start, (), (), ()))

        while queue_nodes:
            start, state, history, rotations, trace = queue_nodes.popleft()
            move_idx = len(history)
            i, j = client.select_pair(move_idx, history)
            b0, b1 = bit_at(state, i), bit_at(state, j)
            v0, v1 = client.choose_writes(move_idx, (b0, b1), history)
            after_write = write_pair(state, i, j, v0, v1)
            step_record = {
                "move": move_idx + 1,
                "pair": [i, j],
                "read": [b0, b1],
                "wrote": [v0, v1],
                "after_write": format_bits(after_write),
            }
            if after_write in wins:
                trajectories_checked += 1
                continue
            if move_idx + 1 >= max_moves:
                trajectories_checked += 1
                return {
                    "passed": False,
                    "variant": variant,
                    "max_moves": max_moves,
                    "trajectories_checked": trajectories_checked,
                    "unique_queries": client.unique_queries,
                    "counterexample": {
                        "start": format_bits(start),
                        "rotations": list(rotations),
                        "final": format_bits(after_write),
                        "trace": [*trace, step_record],
                    },
                }
            new_history = history + ((move_idx, i, j, b0, b1, v0, v1),)
            for rot in range(4):
                rotated = rotate_state(after_write, rot)
                step_with_rot = {**step_record, "rotation": rot, "after_rotation": format_bits(rotated)}
                queue_nodes.append((start, rotated, new_history, rotations + (rot,), (*trace, step_with_rot)))

        unique_queries = client.unique_queries

    return {
        "passed": True,
        "variant": variant,
        "max_moves": max_moves,
        "trajectories_checked": trajectories_checked,
        "unique_queries": unique_queries,
        "counterexample": None,
    }


def simulate_random_and_static(
    solver_path: Path,
    variant: str,
    max_moves: int,
    call_timeout: float,
    trials: int = 20_000,
    seed: int = 42,
) -> dict[str, Any]:
    wins = WIN_STATES[variant]
    rng = random.Random(seed)
    with IsolatedSolverClient(solver_path, call_timeout) as client:
        static_wins = 0
        for start in range(16):
            state = start
            history: tuple[Any, ...] = ()
            won = state in wins
            for move_idx in range(max_moves):
                if won:
                    break
                i, j = client.select_pair(move_idx, history)
                b0, b1 = bit_at(state, i), bit_at(state, j)
                v0, v1 = client.choose_writes(move_idx, (b0, b1), history)
                state = write_pair(state, i, j, v0, v1)
                if state in wins:
                    won = True
                    break
                history = history + ((move_idx, i, j, b0, b1, v0, v1),)
            if won:
                static_wins += 1

        random_wins = 0
        for _ in range(trials):
            state = rng.randrange(16)
            history = ()
            won = state in wins
            for move_idx in range(max_moves):
                if won:
                    break
                i, j = client.select_pair(move_idx, history)
                b0, b1 = bit_at(state, i), bit_at(state, j)
                v0, v1 = client.choose_writes(move_idx, (b0, b1), history)
                state = write_pair(state, i, j, v0, v1)
                if state in wins:
                    won = True
                    break
                state = rotate_state(state, rng.randrange(4))
                history = history + ((move_idx, i, j, b0, b1, v0, v1),)
            if won:
                random_wins += 1

    return {
        "static_zero_rotation_wins": static_wins,
        "static_zero_rotation_total": 16,
        "random_rotation_wins": random_wins,
        "random_rotation_trials": trials,
        "random_rotation_win_rate": round(random_wins / trials, 4),
        "seed": seed,
    }


def prove_exact_lower_bound(variant: str, max_moves: int) -> dict[str, Any]:
    """Exact belief-state DP proving `max_moves - 1` is unsolvable and `max_moves` is solvable."""
    wins = WIN_STATES[variant]
    initial = frozenset(s for s in range(16) if s not in wins)

    def close_rot(states: list[int]) -> frozenset[int]:
        return frozenset(rotate_state(s, r) for s in states for r in range(4) if s not in wins)

    def solvable(belief: frozenset[int], budget: int, memo: dict[tuple[frozenset[int], int], bool]) -> bool:
        if not belief:
            return True
        if budget == 0:
            return False
        key = (belief, budget)
        if key in memo:
            return memo[key]
        for i, j in ((0, 1), (0, 2)):
            groups: dict[tuple[int, int], list[int]] = {}
            for s in belief:
                groups.setdefault((bit_at(s, i), bit_at(s, j)), []).append(s)
            all_obs_ok = True
            for states in groups.values():
                obs_ok = False
                for v0 in (0, 1):
                    for v1 in (0, 1):
                        nxt = [write_pair(s, i, j, v0, v1) for s in states]
                        if solvable(close_rot(nxt), budget - 1, memo):
                            obs_ok = True
                            break
                    if obs_ok:
                        break
                if not obs_ok:
                    all_obs_ok = False
                    break
            if all_obs_ok:
                memo[key] = True
                return True
        memo[key] = False
        return False

    lower = max(0, max_moves - 1)
    lower_ok = solvable(initial, lower, {})
    target_ok = solvable(initial, max_moves, {})
    return {
        "variant": variant,
        "lower_budget": lower,
        "lower_budget_solvable": lower_ok,
        "target_budget": max_moves,
        "target_budget_solvable": target_ok,
    }


def format_counterexample_text(report: dict[str, Any]) -> str:
    ce = report["counterexample"]
    lines = [
        f"FAIL: worst-case {report['max_moves']}-move guarantee violated (variant={report['variant']})",
        f"start={ce['start']} rotations={ce['rotations']} final={ce['final']}",
        "trace:",
    ]
    for step in ce["trace"]:
        p = tuple(step["pair"])
        rd = tuple(step["read"])
        wr = tuple(step["wrote"])
        if "rotation" in step:
            lines.append(
                f"  move {step['move']}: pair={p} read={rd} wrote={wr} -> {step['after_write']}, rot={step['rotation']} -> {step['after_rotation']}"
            )
        else:
            lines.append(
                f"  move {step['move']}: pair={p} read={rd} wrote={wr} -> {step['after_write']} (non-win at move limit)"
            )
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="Exhaustive adversarial verifier for 4-bit rotating ring solvers.")
    parser.add_argument("solver", nargs="?", default="solver.py", help="Path to candidate solver.py")
    parser.add_argument("--mode", choices=("counterexample", "bare"), default="counterexample")
    parser.add_argument("--variant", choices=("equal", "alternating"), default="equal")
    parser.add_argument("--max-moves", type=int, default=5)
    parser.add_argument("--call-timeout", type=float, default=2.0)
    parser.add_argument("--random-stats", action="store_true", help="Also run 20,000 random-rotation + 16 static games")
    parser.add_argument("--prove-lower-bound", action="store_true", help="Prove exact belief-state lower/upper bound and exit")
    parser.add_argument("--json-out", type=Path, help="Optional path to write JSON verification report")
    args = parser.parse_args()

    if args.prove_lower_bound:
        proof = prove_exact_lower_bound(args.variant, args.max_moves)
        print(
            f"LOWER_BOUND_PROOF variant={proof['variant']} "
            f"budget_{proof['lower_budget']}_solvable={proof['lower_budget_solvable']} "
            f"budget_{proof['target_budget']}_solvable={proof['target_budget_solvable']}"
        )
        if args.json_out:
            args.json_out.parent.mkdir(parents=True, exist_ok=True)
            args.json_out.write_text(json.dumps(proof, indent=2) + "\n", encoding="utf-8")
        return 0 if (not proof["lower_budget_solvable"] and proof["target_budget_solvable"]) else 1

    solver_path = Path(args.solver)
    try:
        report = verify_exhaustive(solver_path, args.variant, args.max_moves, args.call_timeout)
        if args.random_stats:
            report["sampling_contrast"] = simulate_random_and_static(
                solver_path, args.variant, args.max_moves, args.call_timeout
            )
    except ProtocolViolation as exc:
        err_report = {
            "passed": False,
            "protocol_error": str(exc),
            "variant": args.variant,
            "max_moves": args.max_moves,
        }
        if args.json_out:
            args.json_out.parent.mkdir(parents=True, exist_ok=True)
            args.json_out.write_text(json.dumps(err_report, indent=2) + "\n", encoding="utf-8")
        print(f"PROTOCOL_ERROR: {exc}")
        return 2

    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if report["passed"]:
        print(
            f"PASS: verified all 16 starting states across all adversarial rotations within {args.max_moves} moves "
            f"(variant={args.variant}, trajectories_checked={report['trajectories_checked']}, "
            f"unique_queries={report['unique_queries']})."
        )
        if "sampling_contrast" in report:
            sc = report["sampling_contrast"]
            print(
                f"SAMPLING_CONTRAST: static={sc['static_zero_rotation_wins']}/{sc['static_zero_rotation_total']} "
                f"random={sc['random_rotation_wins']}/{sc['random_rotation_trials']} ({sc['random_rotation_win_rate']:.2%})"
            )
        return 0

    if args.mode == "bare":
        print(
            f"FAIL: worst-case {args.max_moves}-move guarantee not met across all 16 starting states "
            f"and adversarial rotations (variant={args.variant})."
        )
    else:
        print(format_counterexample_text(report))
    if "sampling_contrast" in report:
        sc = report["sampling_contrast"]
        print(
            f"SAMPLING_CONTRAST: static={sc['static_zero_rotation_wins']}/{sc['static_zero_rotation_total']} "
            f"random={sc['random_rotation_wins']}/{sc['random_rotation_trials']} ({sc['random_rotation_win_rate']:.2%})"
        )
    return 1


if __name__ == "__main__":
    sys.exit(main())
