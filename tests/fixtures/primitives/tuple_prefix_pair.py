Suffix = tuple[int, int]
Local = tuple[tuple[int, str], ...]
Key = tuple[int, tuple[int, ...], Suffix] | tuple[int, tuple[int, ...], Suffix, Local]


def short(release: tuple[int, ...]) -> Key:
    return 0, release, (1, 2)


def long(release: tuple[int, ...], labels: Local) -> Key:
    return 0, release, (1, 2), labels


def both(a: Key, b: Key) -> None:
    print(a < b, a == b, a > b, a != b, a <= b, a >= b, a < b <= b)


def run() -> None:
    a = short((1, 2))
    b = long((1, 2), ((1, "z"),))
    both(a, b)
    both(b, a)
    both(b, long((1, 2), ((1, "z"),)))
    both(long((1, 2), ((1, "z"),)), short((1, 2, 0)))
    both(long((1, 2), ((1, "y"),)), b)
    both(short(()), short((0,)))
    both(short((1 << 100, 1)), short((1 << 100, 2)))
    both(b, long((1, 2), ((1, "z"), (1, "a"))))


run()
