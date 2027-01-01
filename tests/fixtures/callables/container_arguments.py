from collections.abc import Callable
from typing import Optional


def order(values: list[int]) -> None:
    values.sort()


def named(data: dict[str, str]) -> str:
    return data["name"]


class Batch:
    def __init__(self, *, visit: Optional[Callable[[list], None]] = None) -> None:
        items = [2, 1, 3]
        if visit is not None:
            visit(items)
        self.first = items[0]


def labeled(transform: Callable[[dict], str] | None = None) -> str:
    if transform is None:
        return "unset"
    return transform({"name": "saved"})


def run() -> None:
    print(Batch().first, Batch(visit=order).first)
    print(labeled(), labeled(named))


run()
