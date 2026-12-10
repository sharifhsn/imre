"""list.insert at any index and list.remove of the first equal member."""


def integers() -> None:
    values = [10, 20, 30]
    values.insert(0, 5)
    values.insert(2, 15)
    values.insert(100, 99)
    values.insert(-1, 98)
    values.insert(-100, 1)
    print(values)
    values.remove(15)
    values.remove(1)
    values.remove(99)
    print(values)
    values.insert(len(values), 2**70)
    values.insert(1, 2**70)
    values.remove(2**70)
    print(values)
    try:
        values.remove(7)
    except ValueError as error:
        print("ValueError", error)
    print(values, len(values))
    try:
        values.insert(2**80, 1)
    except OverflowError as error:
        print("OverflowError", error)
    print(values)


def strings() -> None:
    encodings: list[str] = []
    encodings.insert(0, "utf_8")
    encodings.insert(0, "ascii")
    encodings.insert(1, "cp1252")
    encodings.insert(-1, "latin_1")
    print(encodings)
    names = ["Latin Based", "Greek", "Latin Based", "Cyrillic"]
    if "Latin Based" in names:
        names.remove("Latin Based")
    print(names)
    names.remove("Latin" + " " + "Based")
    print(names)
    try:
        names.remove("Thai")
    except ValueError as error:
        print("ValueError", error)
    for name in ["Greek", "Cyrillic"]:
        names.remove(name)
    print(names, len(names))
    names.insert(5, "tail")
    names.insert(-5, "head")
    print(names)


def payloads() -> None:
    chunks = [b"ab", b"cd", b"ab"]
    chunks.insert(1, b"xy")
    chunks.remove(b"ab")
    print(chunks)
    rows: list[tuple[str, int]] = [("a", 1)]
    rows.insert(0, ("b", 2))
    rows.insert(9, ("c", 3))
    print(rows)
    nested: list[list[int]] = [[1], [2]]
    nested.insert(1, [9, 9])
    print(nested)
    ratios = [0.5, 1.5]
    ratios.insert(1, 1.0)
    print(ratios)


integers()
strings()
payloads()
