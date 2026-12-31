from enum import StrEnum
from typing import Any


class Level(StrEnum):
    WARNING = "warn"


def render(text: Any, mark: bool | None, suffix: bool = True) -> str:
    if not isinstance(text, str):
        text = str(text)
    parts = []
    if mark is not None:
        parts.append(f"<{1 if mark else 22}>")
    parts.append(text)
    if suffix:
        parts.append("~")
    return "".join(parts)


print(render("hé", None), render(0, True), render(False, False, False))
print(render(None, True), render(b"k", None), render("雪", None, False))
print(render(Level.WARNING, True))


def encode(value: object, add_prefix: bool) -> str:
    labels = []
    if add_prefix:
        labels.append("ok")
    labels.append(value)
    labels.append("after")
    return "/".join(labels)


for flag in (True, False):
    print(encode("é", flag))
    try:
        print(encode(33, flag))
    except TypeError as exc:
        print(exc)
