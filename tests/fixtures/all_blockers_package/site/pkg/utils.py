from __future__ import annotations

from .constant import COMMON, FIRST, LATER


def uncommon(character: str) -> bool:
    return character not in COMMON


def later() -> int:
    return LATER + FIRST
