import chr_ordering_names


def first(names: list[str]) -> str:
    best = names[0]
    for name in names:
        if name < best:
            best = name
    return best


print(first(chr_ordering_names.letters([1, 2])))
