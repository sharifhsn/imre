from collections.abc import Iterable, Sequence
from typing import TypeVar


class Record:
    def __init__(self, name: str, enabled: bool | None) -> None:
        self.name = name
        self.enabled = enabled


R = TypeVar("R", bound=Record)


def collect(source: Iterable[R], keep_all: bool) -> list[tuple[int, R]]:
    output = [
        (n, item)
        for n, item in enumerate(source)
        if keep_all or item.enabled is not None
    ]
    return output


class Table:
    def __init__(self, rows: Sequence[Record], all_rows: bool = False) -> None:
        self.entries: list[tuple[int, Record]] = collect(rows, keep_all=all_rows)


def run() -> None:
    a = Record("first", None)
    b = Record("next", False)
    one = Table([a, b])
    two = Table((a, b), True)
    for number, row in one.entries:
        print(number, row.name)
    for number, row in two.entries:
        print(number, row.name)


run()
