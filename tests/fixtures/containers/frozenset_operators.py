"""Equality with a set, in-place operators and hashes of frozen sets of tuples, classes and sets."""


class Span:
    def __init__(self, low: int, high: int) -> None:
        self.low = low
        self.high = high

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Span):
            return NotImplemented
        return self.low == other.low and self.high == other.high

    def __hash__(self) -> int:
        return hash(self.low) ^ hash(self.high) * 31


def grown(base: frozenset[int], extra: set[int]) -> frozenset[int]:
    base |= extra
    return base


def equality() -> None:
    frozen: frozenset[int] = frozenset({1, 2, 3})
    plain: set[int] = {3, 2, 1}
    other: set[int] = {1, 2}
    print(frozen == plain, plain == frozen, frozen != plain, plain != frozen)
    print(frozen == other, other == frozen, frozen != other, other != frozen)
    words: frozenset[str] = frozenset({"a", "b"})
    names: set[str] = {"b", "a"}
    print(words == names, names == words, words != names)
    names.add("c")
    print(words == names, names == words, words != names)
    empty: frozenset[int] = frozenset()
    nothing: set[int] = set()
    print(empty == nothing, nothing == empty, empty == frozen)
    pairs: frozenset[tuple[int, str]] = frozenset({(1, "a"), (2, "b")})
    listed: set[tuple[int, str]] = {(2, "b"), (1, "a")}
    print(pairs == listed, listed != pairs)


def in_place() -> None:
    first: frozenset[int] = frozenset({1, 2, 3})
    alias = first
    first |= {3, 4}
    print(sorted(first), sorted(alias), first is alias)
    first &= frozenset({2, 3, 4, 5})
    print(sorted(first), sorted(alias))
    first -= {4}
    print(sorted(first), sorted(alias), isinstance(first, frozenset))
    print(sorted(grown(alias, {9, 8})), sorted(alias))
    words: frozenset[str] = frozenset({"a"})
    kept = words
    words |= frozenset({"b"})
    words |= {"c"}
    print(sorted(words), sorted(kept))
    words -= {"a"}
    words &= {"b", "z"}
    print(sorted(words), len(kept))


def hashes() -> None:
    forward: frozenset[tuple[int, str]] = frozenset({(1, "a"), (2, "b"), (3, "c")})
    backward: frozenset[tuple[int, str]] = frozenset([(3, "c"), (2, "b"), (1, "a")])
    shorter: frozenset[tuple[int, str]] = frozenset({(1, "a"), (2, "b")})
    print(hash(forward) == hash(backward), hash(forward) == hash(shorter))
    print(hash(shorter | {(3, "c")}) == hash(forward))

    spans: frozenset[Span] = frozenset({Span(1, 2), Span(3, 4), Span(1, 2)})
    again: frozenset[Span] = frozenset([Span(3, 4), Span(1, 2)])
    print(len(spans), spans == again, hash(spans) == hash(again))
    print(hash(spans))
    print(hash(frozenset({Span(5, 6)})), hash(Span(5, 6)))
    none: frozenset[Span] = frozenset()
    print(hash(none))

    empty: frozenset[int] = frozenset()
    nested: frozenset[frozenset[int]] = frozenset({frozenset({1, 2}), frozenset({3}), empty})
    print(hash(nested))
    reordered: frozenset[frozenset[int]] = frozenset([empty, frozenset({3}), frozenset({2, 1})])
    print(hash(nested) == hash(reordered), nested == reordered)
    print(hash(frozenset({0, 1})), hash(frozenset([1, 0, 1])))

    by_set: dict[frozenset[tuple[int, str]], str] = {forward: "three", shorter: "two"}
    print(by_set[backward], by_set[frozenset({(2, "b"), (1, "a")})])


LETTERS = frozenset("".join(["hello", " ", "world"]))


def characters() -> None:
    vowels = frozenset("aeiou")
    print(sorted(vowels), len(vowels), "e" in vowels, "z" in vowels)
    print(sorted(LETTERS), len(LETTERS), "w" in LETTERS, sorted(LETTERS & vowels))
    print(sorted(frozenset("")), frozenset("abc") == frozenset("cab"), frozenset("abc") == {"a", "b", "c"})


equality()
in_place()
hashes()
characters()
