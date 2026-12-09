from typing import Dict, FrozenSet, List, Optional, Set, Tuple

Match = Tuple[str, float]
Matches = List[Match]
Table = Dict[str, List[int]]


def merge(results: List[Matches]) -> Matches:
    merged: Matches = []
    for result in results:
        for name, ratio in result:
            merged.append((name, ratio * 2))
    return merged


def first(names: List[str]) -> Optional[str]:
    return names[0] if names else None


def count(table: Table, seen: Set[int], fixed: FrozenSet[str], pair: Tuple[int, ...]) -> int:
    total = len(fixed) + len(pair)
    for values in table.values():
        for value in values:
            if value not in seen:
                seen.add(value)
                total += value
    return total


print(merge([[("a", 0.5)], [("b", 1.0), ("c", 0.25)]]))
print(first(["x", "y"]) or "-", first([]) or "-")
print(count({"a": [1, 2], "b": [2, 3]}, {3}, frozenset({"p", "q"}), (7, 8, 9)))
