from collections.abc import Sequence


def unique(words: Sequence[str]) -> set[str]:
    return set(words)


def numbers(values: Sequence[int]) -> None:
    print(sorted(set(values)))


words = ["m", "b", "m"]
result = unique(words)
result.add("c")
print(words, sorted(result))
print(sorted(unique(("a", "b", "b"))))
numbers([1, 1, 5])
numbers((3, 2, 3))
