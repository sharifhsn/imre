class Pair:
    __slots__ = ("_members",)

    def __init__(self, first: str, second: str) -> None:
        self._members: frozenset[str] = frozenset((first, second))

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Pair):
            return NotImplemented
        return self._members == other._members

    def __hash__(self) -> int:
        return hash(self._members)

    def names(self) -> str:
        return "+".join(sorted(self._members))


class Cell:
    def __init__(self, row: int, column: int, label: str) -> None:
        self.row = row
        self.column = column
        self.label = label

    def __eq__(self, other: object) -> bool:
        return isinstance(other, Cell) and (self.row, self.column, self.label) == (
            other.row,
            other.column,
            other.label,
        )

    def __hash__(self) -> int:
        return hash((self.row, self.column)) ^ 7


PAIRS: frozenset[Pair] = frozenset(
    {
        Pair("CJK", "Hiragana"),
        Pair("Hiragana", "CJK"),
        Pair("Latin", "IPA"),
    }
)


def compatible(first: str, second: str) -> bool:
    return Pair(first, second) in PAIRS


print(len(PAIRS), compatible("Hiragana", "CJK"), compatible("IPA", "Latin"), compatible("CJK", "IPA"))
print(sorted([pair.names() for pair in PAIRS]))
print(Pair("a", "b") == Pair("b", "a"), Pair("a", "b") != Pair("a", "c"), Pair("a", "b") == "a")
# hash() is what the class returns, not a hash of the record.
print(hash(Pair("a", "b")) == hash(frozenset(("b", "a"))), hash(Pair("a", "b")) == hash(Pair("b", "a")))
print(hash(Cell(1, 2, "x")) == hash((1, 2)) ^ 7, hash(Cell(1, 2, "x")) == hash(Cell(1, 2, "y")))

seen: set[Pair] = set()
for first, second in [("a", "b"), ("b", "a"), ("a", "c"), ("c", "a"), ("d", "d")]:
    seen.add(Pair(first, second))
print(len(seen), Pair("c", "a") in seen, Pair("c", "b") in seen)
seen.discard(Pair("b", "a"))
print(len(seen), Pair("a", "b") in seen)
print(seen == {Pair("a", "c"), Pair("d", "d")}, seen == {Pair("a", "c")})

scores: dict[Cell, int] = {Cell(0, 0, "a"): 1, Cell(0, 1, "b"): 2}
scores[Cell(0, 0, "a")] = 10
scores[Cell(0, 0, "z")] = 3
print(len(scores), scores[Cell(0, 0, "a")], scores[Cell(0, 1, "b")], scores.get(Cell(9, 9, "q"), -1))
print(sorted([(cell.row, cell.column, cell.label) for cell in scores]))
print(Cell(1, 1, "k") in scores, Cell(0, 0, "z") in scores)
by_pair: dict[Pair, list[int]] = {}
for index, (first, second) in enumerate([("x", "y"), ("y", "x"), ("x", "z")]):
    by_pair.setdefault(Pair(first, second), []).append(index)
print(sorted([pair.names() + "=" + ",".join([str(index) for index in found]) for pair, found in by_pair.items()]))
