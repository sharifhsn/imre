selected = frozenset({2, 4, 5}).__contains__


def get(words: frozenset[str], nums: frozenset[int]) -> None:
    print(len(words), "a" in words, 4 in nums, len(nums))
    print(words.__contains__("b"), nums.__contains__(-1))


def active(n: int) -> bool:
    return selected(n)


get(frozenset({"a", "é"}), frozenset([-1, 2, -1]))
print(active(2), active(8))
