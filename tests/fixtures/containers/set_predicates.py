"""Direct set predicates consume only the required part of an iterable."""


def observe(x: int) -> int:
    print("pull", x)
    return x


def receiver() -> set[int]:
    print("left")
    return {1, 2}


def argument() -> list[int]:
    print("right")
    return [1, 1, 2, 3]


def changing(s: set[int], n: int) -> int:
    if n == 1:
        s.add(4)
    return observe(n)


def run() -> None:
    s = {1, 2}
    frozen = frozenset([1, 2])
    empty: set[int] = set()
    print(receiver().issuperset(argument()))
    print(s.issubset(s), s.issuperset({1, 3}), s.isdisjoint({3, 4}))
    print(frozen.issubset(s), frozen.issuperset(s), s.isdisjoint(frozen))
    print(frozen.issubset(observe(i) for i in argument()))
    print(s.issuperset(observe(i) for i in [1, 3, 2]))
    print(s.isdisjoint(observe(i) for i in [0, 2, 3]))
    print(empty.issubset(observe(i) for i in argument()))
    print(empty.issuperset(empty), empty.isdisjoint(s))
    print(s.issubset(changing(s, i) for i in argument()))
    cursor = iter([1, 2, 4, 10])
    print(frozen.issuperset(cursor), next(cursor))
    letters = frozenset("1.αβ")
    for version in ["", "α.1", "ββ", "1\x00", "٢.1"]:
        print(letters.issuperset(version), letters.isdisjoint(version), letters.issubset(version))
    try:
        print(empty.issubset(1 // n for n in [1, 0]))
    except ZeroDivisionError:
        print("pulled")


run()
