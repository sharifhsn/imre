import sys


def letters(codes: list[int]) -> list[str]:
    return [chr(code) for code in codes]


def first(names: list[str]) -> str:
    best = names[0]
    for name in names:
        if name < best:
            best = name
    return best


print(first(letters([len(argument) for argument in sys.argv])))
