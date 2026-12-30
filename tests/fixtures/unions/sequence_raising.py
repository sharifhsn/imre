from typing import Sequence


def convert(item: str) -> str:
    print("visit", item)
    if item == "bad":
        raise ValueError("bad input")
    return item.upper()


def record(items: Sequence[str]) -> list[str]:
    items = [convert(item) for item in items]
    return items


try:
    print(record(("start", "bad", "later")))
except ValueError as exc:
    print(str(exc))
print(record(("first", "second")))
