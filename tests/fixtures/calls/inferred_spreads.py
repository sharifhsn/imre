"""A runtime-width tail retains tuple identity and evaluates in source order."""


def report(prefix: str, *items, after: int = 0) -> None:
    print(prefix, len(items), after)
    for value in items:
        print(value)


def identity(source: tuple[int, ...], *items) -> bool:
    return source is items


def mark(n: int) -> int:
    print("mark", n)
    return n


def clear(items: list[int]) -> int:
    print("clear")
    items.clear()
    return 37


def forward(label: str, *items) -> None:
    report(label, -1, *items)


def run(parts: list[int], saved: tuple[int, ...]) -> None:
    report("many", mark(1), *parts, mark(3), *parts, after=clear(parts))
    report("empty", *parts)
    report("tuple", *saved)
    print(identity(saved, *saved))
    forward("forward", *saved)


run([14, 15], (5, 6, 7))
run([], ())
