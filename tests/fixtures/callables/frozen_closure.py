from typing import Callable


def contains(items: list[int]) -> Callable[[int], bool]:
    return frozenset(items).__contains__


def run() -> None:
    n = 1 << 123
    keys = [1, n, 4, n]
    member = contains(keys)
    keys.clear()
    print(member(n), member(n + 1), member(1), member(0))


def get(xs: list[str]) -> Callable[[str], bool]:
    return frozenset(xs).__contains__


run()
labels = ["one", "雪", "one"]
has = get(labels)
labels.clear()
print(has("one"), has("neige"), has("雪"))
