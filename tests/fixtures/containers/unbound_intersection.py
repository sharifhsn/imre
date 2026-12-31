"""Unbound set intersection first consumes its operands, then computes."""

from pathlib import Path


def overlap(rows: list[list[Path]]) -> set[Path]:
    return set.intersection(*(set(row) for row in rows))


def effect(values: set[int], index: int) -> set[int]:
    print("arg", index)
    values.add(index)
    return values


def bulk(rows: list[set[int]]) -> set[int]:
    return set.intersection(*rows)


def run() -> None:
    rows = [[Path("x"), Path("y")], [Path("x")], [Path("z"), Path("x")]]
    result = overlap(rows)
    print(len(result), Path("x") in result)
    original = {3}
    copy = bulk([original])
    copy.add(7)
    print(len(copy), len(original))
    print(len(set.intersection(original, {3, 4})))
    print(len(set.intersection(original, {3, 4}, {5})))
    changed = set.intersection(*(effect(original, n) for n in [4, 5, 6]))
    print(len(changed), 6 in changed)
    try:
        print(len(bulk([])))
    except TypeError as exc:
        print(str(exc))


run()
