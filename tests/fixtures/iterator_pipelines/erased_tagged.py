from typing import Any


def scan(value: Any) -> None:
    for item in iter(value):
        print(repr(item))


def feed(word: str | None, n: str | bytes) -> None:
    row: tuple[str | None, str | bytes, bool | None] = word, n, True
    scan(row)


feed(None, "word")
feed("yes", b"abc")
