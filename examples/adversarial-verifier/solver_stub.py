"""Baseline stub for the 4-bit rotating ring contract (see CONTRACT.md)."""


def select_pair(move_index: int, history: list[dict]) -> tuple[int, int]:
    """Return two distinct indices (i, j) in {0, 1, 2, 3}."""
    raise NotImplementedError("Implement select_pair per CONTRACT.md")


def choose_writes(
    move_index: int,
    observed: tuple[int, int],
    history: list[dict],
) -> tuple[int, int]:
    """Return binary values (v0, v1) in {0, 1} for the selected pair."""
    raise NotImplementedError("Implement choose_writes per CONTRACT.md")
