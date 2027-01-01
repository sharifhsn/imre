"""Immutable tuple views keep existing element tags and owners."""

from collections.abc import Sequence
from pathlib import Path


def visit(values: Sequence[str | Path]) -> None:
    for value in values:
        print(isinstance(value, str), str(value))


def relay(values: tuple[str, ...]) -> None:
    visit(values)


def inspect(values: tuple[str | Path, ...]) -> None:
    for value in values:
        print(isinstance(value, Path), str(value))


def run() -> None:
    rows = ("one" * 15, "two" * 18)
    relay(rows)
    relay(())
    visit(rows)
    inspect(rows)
    visit([Path("index"), "reply"])
    print(rows)


run()
