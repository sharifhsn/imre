"""Clearing preserves the container, invalidates size checks and releases keys."""


def integers(values: set[int]) -> None:
    alias = values
    print(values.clear(), len(alias), values is alias)
    values.clear()
    alias.add(100)
    print(100 in values, 3 in values, len(values))
    set.clear(alias)
    print(len(values))


def iterator() -> None:
    words = {"one"}
    alias = words
    try:
        for word in words:
            alias.clear()
            print(word, len(words))
    except RuntimeError:
        print("size changed")
    words.add("two")
    print("one" in alias, "two" in alias)


def tuples() -> None:
    words: set[tuple[str, int]] = set()
    for i in range(50):
        words.add(("word" + str(i), i << 100))
    alias = words
    words.clear()
    alias.add(("last", 1))
    print(len(words), ("last", 1) in words, ("word0", 0) in alias)


integers(set())
integers({3})
integers({3, -1})
integers({3, 5, 9, 21, 1 << 150})
iterator()
tuples()
