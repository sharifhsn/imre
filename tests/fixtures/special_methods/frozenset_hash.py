class Pair:
    __slots__ = ("_members",)

    def __init__(self, a: str, b: str) -> None:
        self._members: frozenset[str] = frozenset((a, b))

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Pair):
            return NotImplemented
        return self._members == other._members

    def __hash__(self) -> int:
        return hash(self._members)


def same(left: frozenset[str], right: frozenset[str]) -> bool:
    return hash(left) == hash(right)


NONE: list[str] = []
EMPTY = frozenset(NONE)
left = frozenset(("alpha", "beta", "gamma"))
right = frozenset(["gamma", "alpha", "beta", "alpha"])
print(hash(EMPTY), same(left, right), same(left, frozenset(("alpha", "beta"))))
print(same(frozenset(["x"]), frozenset(("x",))), same(frozenset(["é", "😀"]), frozenset(("😀", "é"))))
print(same(EMPTY, frozenset(NONE)), same(EMPTY, frozenset(("",))), hash(left) == hash(left))
print(hash(Pair("a", "b")) == hash(Pair("b", "a")), Pair("a", "b") == Pair("b", "a"))
print(hash(Pair("a", "b")) == hash(Pair("a", "c")), Pair("a", "b") == Pair("a", "c"))
print(hash(Pair("a", "a")) == hash(frozenset(["a"])), Pair("a", "b") != Pair("b", "a"))
