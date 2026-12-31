from collections import defaultdict


def inspect() -> None:
    table: defaultdict[int, tuple[str, ...]] = defaultdict(tuple)
    alias = table
    factory = table.default_factory
    if factory is not None:
        print(factory is tuple)
    print(alias.get(1) is None, len(table))
    print(len(alias[1]), len(table), 1 in table)
    words = ["north", "west"]
    table[1] = tuple(words)
    print(len(alias[1]), alias[1][1], len(alias.__missing__(3)))
    print(len(table[1]), 3 in table)
    alias.default_factory = None
    print(table.default_factory is None, len(table[3]))
    try:
        print(len(table[8]))
    except KeyError:
        print("not present", 8 in table)
    alias.default_factory = tuple
    table.clear()
    print(len(alias[9]), len(table))


inspect()
