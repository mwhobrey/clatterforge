"""Plausible-looking wrong solver that passes 100% of static boards and ~94.3% of random games.

It sweeps opposite/adjacent pairs and forces both bits to 1, which succeeds whenever
the board stops rotating, yet fails deterministically against adversarial rotations.
"""

_PAIRS = ((0, 2), (0, 1), (2, 3), (1, 3), (0, 2))


def select_pair(move_index: int, history: list[dict]) -> tuple[int, int]:
    del history
    return _PAIRS[move_index % len(_PAIRS)]


def choose_writes(
    move_index: int,
    observed: tuple[int, int],
    history: list[dict],
) -> tuple[int, int]:
    del move_index, observed, history
    return (1, 1)
