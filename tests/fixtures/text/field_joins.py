def coordinates(sep: str, values: list[int]):
    return sep.join(str(x) for x in values), sep.join(map(str, values))


def show_identity(first: tuple[str, str], second: tuple[str, str]):
    print(first, first[0] is second[0], first[1] is second[1])


for values in [[0], [], [-(1 << 62), -1, (1 << 62) - 1], [0, -(1 << 63), (1 << 64) - 1]]:
    show_identity(coordinates("🌱\0", values), coordinates("🌱\0", values))
print(coordinates("", [0, 9, 10, 99, 100]))

# Take the separator from the list that is about to be joined.
groups = [[1, 2, 9], [3, 4, 8]]
alias = groups[0]
print(str(groups[-1].pop()).join(str(x) for x in groups.pop()))
print(str(alias.pop()).join(map(str, groups.pop())))
print(len(groups), len(alias))


def row(label: str, x: int):
    return "".join(str(x) for x in [x, label]), "".join(map(str, [label, x]))


label = "界" + str(42)
show_identity(row("", 7), row("", 7))
print(row(label, -(1 << 80)))
print("|".join(str(x) for x in []), "|".join(map(str, [])))
print("|".join(str(x) for x in [label]) is label, "|".join(map(str, [label])) is label)
print("".join(str(x) for x in [label, ""]) is label, "".join(map(str, ["", label])) is label)

# A missing final field raises IndexError before conversion can raise ValueError.
for number, missing in [(9, False), (10**4300, True), (10**4300, False)]:
    for use_map in (False, True):
        cells = ["first", "→"] if missing else ["last", "first", "→"]
        try:
            if use_map:
                print(cells.pop().join(map(str, [cells.pop(), number, cells.pop()])))
            else:
                print(cells.pop().join(str(x) for x in [cells.pop(), number, cells.pop()]))
        except (IndexError, ValueError) as error:
            print(error)
        print(len(cells))
