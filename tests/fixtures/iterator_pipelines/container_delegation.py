"""Typed container delegation keeps the iterator live across suspension."""
from collections.abc import Iterator


def stream(items: list[int], explicit: bool) -> Iterator[int]:
    if explicit:
        yield from iter(items)
    else:
        yield from items
    yield -1


def nested(items: list[str]) -> Iterator[str]:
    for item in items:
        yield from item
    yield from ("end", "!")


def test(explicit: bool) -> None:
    data = [2, 3]
    for value in stream(data, explicit):
        print(value)
        if value == 2:
            data.append(5)
    for value in stream(data, explicit):
        if value == 3:
            break
        print(value)
    print(data)


test(True)
test(False)
for item in nested(["ab", "", "πς"]):
    print(item)
