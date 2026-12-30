def count(text: str) -> int:
    counts = {}
    for key in text.split():
        counts[key] = counts.get(key, 0) + 1
    return len(counts)


def negative(key: str) -> int:
    counts = {}
    counts[key] = counts.get(key, 1) - 2
    return counts[key]


print(count("a b a 京都 b"), count(""), negative("x"))


def count_rows(lines: list[str]) -> None:
    amounts = {"hot": (1 << 62) - 2, "é": 0, "x": 0}
    for line in lines:
        try:
            for key in line.split():
                amounts[key] += 1
        except KeyError:
            print("missing")
    print(amounts)


count_rows(["hot é hot", "x x é", "", "   x\u3000missing x", "hot hot"])


def fields(text: str, default: int, delta: int) -> None:
    table = {"first": 9, "max": (1 << 62) - 1, "wide": 1 << 80}
    word = "empty"
    for word in text.split():
        table[word] = table.get(word, default) + delta
    print(word, len(table))
    for name, value in table.items():
        print(name, value)


def missing(line: str) -> None:
    table = {"aa": 0, "bb": 1}
    word = "empty"
    try:
        for word in line.split():
            table[word] += 1
    except KeyError:
        print("missing", word)
    print(word, len(table))
    for name, value in table.items():
        print(name, value)


def overwrite(text: str) -> None:
    counts: dict[str, int] = {}
    for text in text.split():  # noqa: B020, PLR1704 - loop target aliases the input
        counts[text] = counts.get(text, 0) + 1
    print(text, len(counts))
    for name, value in counts.items():
        print(name, value)


for text in ["", "\x1c\t \r\n", "first", "a\u2002a\x1f漢\n🙂\x00", "first last first"]:
    fields(text, 3, 2)
    overwrite(text)
fields("one one first max two", 0, 1)
fields("first first wide wide last", 0, -3)
fields("first new last", 1 << 80, 7)
fields("first new", 0, 1 << 91)
missing("aa bb aa cc dd")
missing("")
missing("bb bb")


def distinct_and_repeated(size: int) -> None:
    words = ["語/" + str(i) for i in range(size)]
    words.extend(["x", "x\x00", "x", "語/4", "語/8193"])
    table: dict[str, int] = {}
    for key in words:
        table[key] = table.get(key, -1) + 2
    print(len(table), table["x"], table["語/4"])
    for key in words:
        table[key] += 3
    print(sum(table.values()), table["x\x00"], table["語/8193"])


distinct_and_repeated(8194)


def private_keys(n: int, start: int, delta: int) -> None:
    counts: dict[str, int] = {}
    for i in range(n):
        name = "大阪\x00" + str(i % 17)
        counts[name] = counts.get(name, start) + delta
    for i in range(n):
        key = "a very long sequence of letters/" + str(i % 3)
        counts[key] = counts.get(key, start) - delta
    print(len(counts), sum(counts.values()))
    for printed, value in counts.items():
        print(printed, value)


def with_observer() -> None:
    counts: dict[str, int] = {}
    for i in range(3):
        key = "prefix/" + str(i)
        counts[key] = counts.get(key, 1) - 3
    # The extra reads are outside the update. Two reads for each write
    # on average do not prove the first key can be discarded.
    print(key)
    key = "replacement"
    print(key)


for n in [-1, 0, 1, 4097]:
    private_keys(n, -2, 3)
    private_keys(n, (1 << 62) - 2, 1)
    private_keys(n, 3, -(1 << 93))
with_observer()


def update_from(other: dict[str, int], table: dict[str, int], word: str, text: str) -> None:
    # The first key agrees at run time. A later token names a different
    # slot. Both still have the same layout as the lookup key.
    for key in text.split():
        table[key] = table.get(word, 9) + 1
    print(table)
    for key in text.split():
        table[key] = other.get(key, 3) + 2
    print(other)
    print(table)
    for i in range(5):
        joined = "ab" + str(i)
        table[joined] = other.get(joined, 0) + 1
    print(other)
    print(table)


left = {"a": 4, "b": 10, "ab3": 19}
right = {"a": 1, "ab0": 34}
update_from(left, right, "a", "a b b c a")
update_from(left, left, "a", "a b b c a")
