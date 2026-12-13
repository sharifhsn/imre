# Lists of tuples passed to callees that only read or append them are split
# into columns across the call by cloning the callee (column clones).


class Holder:
    items: list[tuple[str, int]]

    def __init__(self, items: list[tuple[str, int]]) -> None:
        self.items = items


def count(pairs: list[tuple[str, int]]) -> int:
    # Read-only: capable.
    total = 0
    for i in range(len(pairs)):
        name, value = pairs[i]
        total += len(name) * 100 + value
    return total


def add(pairs: list[tuple[str, int]], name: str, value: int) -> None:
    # Append of a tuple display: capable.
    pairs.append((name, value))


def outer(pairs: list[tuple[str, int]]) -> int:
    # Capable only because count is (transitive fixpoint).
    if pairs:
        return count(pairs) + len(pairs)
    return -1


def depth(pairs: list[tuple[str, int]], i: int) -> int:
    # Recursive: the least fixpoint never admits it.
    if i >= len(pairs):
        return 0
    name, value = pairs[i]
    return value + depth(pairs, i + 1)


def keep(pairs: list[tuple[str, int]]) -> Holder:
    # Stores the list: not capable.
    return Holder(pairs)


def read_only(n: int) -> int:
    pairs: list[tuple[str, int]] = []
    for i in range(n):
        pairs.append((str(i), i))
    return count(pairs)


def mutated(n: int) -> int:
    pairs: list[tuple[str, int]] = []
    for i in range(n):
        add(pairs, "k" + str(i), i * 3)
    add(pairs, "last", -5)
    return count(pairs) * 10 + len(pairs)


def mixed(n: int) -> int:
    # The private list is split; holder.items calls the original count.
    pairs: list[tuple[str, int]] = []
    for i in range(n):
        pairs.append((str(i * 7), i))
    holder = Holder([("x", 1), ("yy", 2)])
    return count(pairs) + count(holder.items)


def transitive(n: int) -> int:
    pairs: list[tuple[str, int]] = []
    for i in range(n):
        pairs.append(("p", i))
    empty: list[tuple[str, int]] = []
    return outer(pairs) * 1000 + outer(empty)


def recursive(n: int) -> int:
    pairs: list[tuple[str, int]] = []
    for i in range(n):
        pairs.append(("r", i + 1))
    return depth(pairs, 0)


def stored(n: int) -> int:
    pairs: list[tuple[str, int]] = []
    for i in range(n):
        pairs.append(("s", i))
    holder = keep(pairs)
    return len(holder.items)


def main() -> None:
    print(f"{read_only(4)} {mutated(3)} {mixed(5)}")
    print(f"{transitive(3)} {recursive(4)} {stored(6)}")


main()
