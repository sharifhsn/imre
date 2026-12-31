"""A conditional local replacement need not change a caller's sequence."""

from pathlib import Path
from typing import Sequence


def render(paths: Sequence[str | Path], replacement: str | None = None) -> None:
    if replacement is not None:
        paths = tuple(replacement if item == "-" else item for item in paths)
    if not paths:
        print("empty")
    for path in paths:
        print(str(path))


def use() -> None:
    original: list[str | Path] = [Path("A"), "-", "B"]
    render(original, "C")
    render(original)
    pair = tuple(original)
    render(pair, "file")
    print(len(original), str(original[1]))
    empty: list[str | Path] = []
    render(empty, "never")


use()


def touched(x: str | None) -> None:
    if x is not None:
        print(tuple(x for i in [0, 1] if i == 0 or (x := None) is None))


touched("live")
