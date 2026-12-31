"""Tuple members are evaluated once and retain their original aliases."""


def mark(n: int) -> int:
    print("mark", n)
    return n


def take(pair: tuple[int, int] = (mark(1), mark(2))) -> int:
    return pair[0] - pair[1]


def update(n: int, state: tuple[list[int], int] = ([0], 2)) -> None:
    state[0].append(n)
    print(state[0], state[1])


print(take(), take((8, 2)), take())
update(1)
update(2, ([3], 4))
update(5)
