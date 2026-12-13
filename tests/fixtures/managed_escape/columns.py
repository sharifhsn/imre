# Private lists of tuples: the escape pass stores them as one list per field
# when no list or element tuple escapes. Exercises aliasing with append through
# the alias, truth tests, negative indexes, a failing element mid-append, an
# escaping read (rejects that family) and IndexError text.


def build(n: int) -> list[tuple[str, int]]:
    out: list[tuple[str, int]] = []
    for i in range(n):
        out.append((str(i), i * i))
    return out


def private(n: int) -> int:
    pairs: list[tuple[str, int]] = [(str(i), i * 3) for i in range(n) if i % 2]
    alias = pairs
    alias.append(("x", 7))
    total = len(pairs) * 1000
    for name, value in pairs:
        total += len(name) + value
    i = 0
    while i < len(alias):
        first = alias[i]
        total += first[1]
        i += 1
    if pairs:
        total += pairs[-1][1]
    return total


def escaping(n: int) -> int:
    pairs: list[tuple[str, int]] = [(str(i), i) for i in range(n)]
    kept = pairs[0]
    again = pairs[0]
    seen: list[tuple[str, int]] = [kept, again]
    return len(build(n)) + len(seen) + (1 if kept == again else 0)


def failing(n: int) -> int:
    pairs: list[tuple[int, int]] = []
    try:
        for i in range(n):
            pairs.append((i, 10 // (3 - i)))
    except ZeroDivisionError:
        pass
    total = len(pairs)
    for a, b in pairs:
        total += a * 100 + b
    return total


def main() -> None:
    print(f"{private(9)} {escaping(4)} {failing(6)}")
    try:
        pairs: list[tuple[str, int]] = [("a", 1)]
        print(pairs[5][0])
    except IndexError as error:
        print("IndexError " + str(error))


main()
