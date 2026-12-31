"""Lifetime and ownership at calls that update fixed integer lists."""


def log_value(events: list[int], value: int) -> None:
    events.append(value)


def put(keys: list[int], values: list[int], events: list[int], i: int, n: int) -> None:
    prior = keys[i]
    if prior != n:
        keys[i] = n
        values[i] = keys[i] + prior
        log_value(events, n)


def update(size: int, original: int, replacement: int) -> None:
    a = [original] * size
    b = [replacement] * (size - 1)
    events: list[int] = []
    for i in [-1, 0, 1, -size, size - 1, -size - 1, size, 1 << 100, -(1 << 100), 0]:
        try:
            put(a, b, events, i, replacement)
        except IndexError as exc:
            print("first", str(exc))
        try:
            put(n=original, events=events, values=a, keys=a, i=i)
        except IndexError as exc:
            print("second", str(exc))
        print(i, len(events))
        if size:
            print(a[0], a[-1])
        if size > 1:
            print(b[0], b[-1])
    print(events)


def external(a: list[int], b: list[int]) -> None:
    put(a, b, a, -1, 12)
    print(a, b)


def grow(a: list[int], b: list[int]) -> None:
    a[0] = 13
    b[0] = 17
    log_value(a, 42)


def dynamic() -> None:
    a = [0]
    b = [0]
    grow(a, b)
    print(a[1], b[0])


def main() -> None:
    for n in [0, 1, 2, 3, 4, 5, 7, 127]:
        update(n, 3, 5)
        update(n, 1 << 110, -7)
        update(n, -(1 << 121), 1 << 130)
        update(n, 1 << 88, 1 << 88)
    external([5], [7])
    external([2, 4, 6, 8], [3, 5])
    dynamic()


main()
