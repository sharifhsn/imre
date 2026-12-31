"""Construction from tuple literals, fixed tuple values and tuple views."""
WORDS = frozenset(("plain", "dotted", "plain"))
KEYS = frozenset((42, -3, 42, 11))


def number(i: int) -> int:
    print("item", i)
    return i


def names() -> tuple[str, str]:
    print("names")
    return "one", "two"


def unique(values: tuple[int, ...]) -> frozenset[int]:
    return frozenset(values)


print(len(WORDS), "plain" in WORDS, "other" in WORDS)
print(len(KEYS), 42 in KEYS, 43 in KEYS)
saved = names()
print("one" in frozenset(saved), len(frozenset(names())))
print(len(frozenset((number(2), number(1), number(2)))))
print(len(unique((17, 18, 17))), len(unique(())))
print(any(item in "a dotted name" for item in WORDS))
