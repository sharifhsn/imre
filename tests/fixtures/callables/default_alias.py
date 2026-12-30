from typing import Callable


def first(n: int = 8) -> int:
    return n


def second(n: int = 7) -> int:
    return 2 * n


def pick(flag: bool) -> Callable[[], int]:
    if flag:
        return first
    return second


for flag in [True, False]:
    selected = pick(flag)
    print(selected(), selected is first, selected is second)
