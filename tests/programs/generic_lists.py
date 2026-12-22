"""Compare direct specializations, including their exception and alias semantics."""


def first[T](xs: list[T]) -> T:
    return xs[0]


def last[Item](xs: list[Item], /) -> Item:
    return xs[-1]


def via_first[T](*, values: list[T]) -> T:
    return first(xs=values)


def integers() -> list[int]:
    print("evaluated")
    return [7, 11]


print(first(integers()) + 1)
print(first([(10, 20)])[1])
print(first([41]) + 1)

# A different declaration sees the same two types in the opposite order.
print(last([(1, 2), (3, 4)])[0])
print(last([7, 11]))
print(via_first(values=["alpha", "beta"]))

rows = [[1, 2], [3]]
row = first(rows)
row.append(42)
print(rows[0][2])

empty: list[tuple[int, int]] = []
try:
    print(first(empty)[0])
except IndexError:
    print("empty pair list")
