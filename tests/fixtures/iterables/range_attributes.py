"""A stored range exposes the start, stop and step it was built from."""

BLOCKS: dict[str, range] = {
    "Basic Latin": range(0, 128),
    "Latin-1 Supplement": range(128, 256),
    "Greek and Coptic": range(880, 1024),
}


def span(block: range) -> int:
    return block.stop - block.start


def describe(block: range) -> str:
    return f"{block.start}..{block.stop} by {block.step}"


def bounds(count: int) -> range:
    return range(count)


def main() -> None:
    plain = range(3, 10)
    print(plain.start, plain.stop, plain.step)
    stepped = range(10, 0, -3)
    print(stepped.start, stepped.stop, stepped.step)
    short = range(5)
    print(short.start, short.stop, short.step)
    print(describe(range(2, 2)), describe(range(-4, 9, 4)))
    print(span(plain), span(range(7)), bounds(6).stop, range(1, 8, 2).step)
    table = sorted((block.start, block.stop, name) for name, block in BLOCKS.items())
    print(table)
    print([span(block) for block in BLOCKS.values()])
    total = 0
    for i in plain:
        total += i
    print(total, plain.start)


main()
