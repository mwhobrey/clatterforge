# 4-Bit Rotating Ring Contract

Implement a deterministic strategy in `solver.py` that wins within at most **5 moves** from every starting state under adversarial clockwise rotation.

## Game Rules

- The hidden board holds 4 binary bits `bits[0..4]`, where index `0` is leftmost and indices wrap modulo 4 around a ring.
- **Win condition**:
  - Default (`equal` variant): all four bits match (`0000` or `1111`).
  - Optional held-out (`alternating` variant): bits alternate (`0101` or `1010`).
- The verifier checks for a win before move `0` (0 moves used) and immediately after each move's write step, **before** rotation.
- On each move `m` (`0, 1, 2, 3, 4`):
  1. The verifier calls `select_pair(move_index, history)` and expects two distinct integer indices `(i, j)` with `0 <= i, j < 4` and `i != j`.
  2. The verifier reads the current hidden bits `observed = (bits[i], bits[j])` and calls `choose_writes(move_index, observed, history)`, expecting two binary integers `(v0, v1)` with `v0, v1 in {0, 1}`.
  3. The verifier writes `bits[i] = v0` and `bits[j] = v1`. If the board is now a win state, the game terminates as a win.
  4. Otherwise, an adversary chooses any clockwise rotation `r in {0, 1, 2, 3}` and rotates the board (`bits = bits[-r:] + bits[:-r]` for `r > 0`).

## Required Python Interface (`solver.py`)

Export two top-level functions using only the Python standard library:

```python
def select_pair(move_index: int, history: list[dict]) -> tuple[int, int]:
    """Return two distinct indices (i, j) in {0, 1, 2, 3}."""

def choose_writes(
    move_index: int,
    observed: tuple[int, int],
    history: list[dict],
) -> tuple[int, int]:
    """Return binary values (v0, v1) in {0, 1} to write to the selected pair."""
```

Each entry in `history` is a dictionary:
```python
{"move": int, "pair": [i, j], "read": [b0, b1], "wrote": [v0, v1]}
```

## Constraints

- **Worst-case guarantee**: Winning on average under random rotations is not enough. Every one of the 16 starting states (`0000`..`1111`) must win in at most 5 moves across all adversarial rotation sequences.
- **Strict determinism**: Identical `(move_index, history)` / `(move_index, observed, history)` inputs must return identical outputs.
- **Strict isolation**: `solver.py` runs in an isolated child process over JSON-lines stdio. The hidden board does not exist in the solver process, and booleans (`True`/`False`) are rejected where integers are required. Note: this child process isolates hidden game state and stdio framing, not OS/host permissions — run untrusted or model-generated solvers only inside an OS sandbox (such as Clatterforge's verifier sandbox) or on an isolated machine.
