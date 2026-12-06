"""Known-good 5-move worst-case solver for the 4-bit rotating ring (equal variant).

Invariant reduction across the 5 moves (starting from all 14 non-win states):
1. Move 0: inspect opposite pair (0, 2) and write (1, 1).
   Every non-win state reduces to weight-3 (one 0) or alternating (0101 / 1010).
2. Move 1: inspect adjacent pair (0, 1) and write (1, 1).
   Alternating states always expose (0, 1) or (1, 0) on an adjacent pair, so
   rewriting both to 1 turns them into weight-3; every remaining state has one 0.
3. Move 2: inspect opposite pair (0, 2).
   If (1, 1) is observed, the single 0 is at index 1 or 3; writing (0, 1) creates
   two adjacent 1s and two adjacent 0s (class 0011 up to rotation). Otherwise we win.
4. Move 3: inspect adjacent pair (0, 1).
   On class 0011, reading equal bits wins immediately by flipping both; reading
   unequal bits (0, 1) or (1, 0) allows swapping to (1, 0) or (0, 1) -> alternating.
5. Move 4: inspect opposite pair (0, 2) on alternating states (0101 / 1010) and flip
   both observed bits to win.
"""


def select_pair(move_index: int, history: list[dict]) -> tuple[int, int]:
    del history
    if move_index in (0, 2, 4):
        return (0, 2)
    return (0, 1)


def choose_writes(
    move_index: int,
    observed: tuple[int, int],
    history: list[dict],
) -> tuple[int, int]:
    del history
    a, b = observed
    if move_index in (0, 1):
        return (1, 1)
    if move_index == 2:
        return (0, 1) if (a, b) == (1, 1) else (1, 1)
    if move_index == 3:
        if (a, b) == (1, 1):
            return (0, 0)
        if (a, b) == (0, 0):
            return (1, 1)
        return (b, a)
    return (1 - a, 1 - b)
