"""`^` on sets and frozen sets, and `^=` rebinding a frozen set."""


def toggled(base: frozenset[int], other: set[int]) -> frozenset[int]:
    base ^= other
    return base


def main() -> None:
    left: set[int] = {1, 2, 3, 4}
    right: set[int] = {3, 4, 5}
    empty: set[int] = set()
    both = left ^ right
    print(sorted(both), sorted(right ^ left), sorted(left ^ left), len(left ^ empty))
    print(sorted(left), sorted(right))
    frozen: frozenset[int] = frozenset({1, 2, 3})
    kept = frozen
    mixed = frozen ^ right
    print(sorted(mixed), sorted(right ^ frozen), sorted(frozen ^ frozen))
    frozen ^= right
    print(sorted(frozen), sorted(kept), frozen is kept)
    print(sorted(toggled(kept, {1, 9})), sorted(kept))
    words: set[str] = {"a", "b", "c"}
    names: frozenset[str] = frozenset({"b", "c", "d"})
    print(sorted(words ^ names), sorted(names ^ words), sorted(words ^ {"a", "z"}))
    names ^= words
    print(sorted(names))
    pairs: set[tuple[int, str]] = {(1, "a"), (2, "b")}
    print(sorted(pairs ^ {(2, "b"), (3, "c")}))
    print(5 ^ 3, 6 ^ 6)
    print((left ^ right) == {1, 2, 5}, (left ^ right) == (right ^ left), isinstance(frozen ^ right, frozenset), isinstance(left ^ frozen, frozenset))


main()
