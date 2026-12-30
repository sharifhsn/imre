from typing import Callable


def take(x: int) -> list[int]:
    return [x, 4]


def run(map: Callable[[int], list[int]]) -> None:
    print(tuple(map(7)))


run(take)
