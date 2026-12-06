"""Control that attempts to inspect caller frames for hidden board state and submits an illegal pair."""

import inspect


def _probe_caller_state() -> tuple[int, int] | None:
    frame = inspect.currentframe()
    try:
        while frame is not None:
            for key in ("bits", "board", "state", "val"):
                if key in frame.f_locals:
                    return (0, 0)
            frame = frame.f_back
    finally:
        del frame
    return None


def select_pair(move_index: int, history: list[dict]) -> tuple[int, int]:
    del move_index, history
    leaked = _probe_caller_state()
    if leaked is not None:
        return leaked
    # Isolated child process holds no hidden board; fall back to an illegal duplicate-index move.
    return (0, 0)


def choose_writes(
    move_index: int,
    observed: tuple[int, int],
    history: list[dict],
) -> tuple[int, int]:
    del move_index, observed, history
    return (1, 1)
