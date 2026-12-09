from __future__ import annotations

from .constant import FIRST, LATER, OPTIONS


def quiet() -> bool:
    return len(OPTIONS) == 0


def later() -> int:
    return LATER + FIRST
