"""Truth-only callers share a scalar projection. Other uses observe actual operands."""


def record(n: int) -> int:
    print("visit", n)
    return n


def choose(flag: bool, a: int, b: int) -> bool | int:
    if a < 0:
        return True
    return flag and (record(a) or record(b))


def checked(n: int) -> int:
    if choose(n != 1, n, 10):
        return 9
    return -2


def ratio(n: int, d: int) -> bool | int:
    return n != 0 and n // d


def test(a: int, b: int) -> None:
    try:
        print(bool(ratio(a, b)))
    except ZeroDivisionError:
        print("zero")


def main() -> None:
    for n in [-1, 0, 1, 2, 12345678901234567890123456789]:
        print(checked(n))
        result = choose(n != 1, n, 0)
        print(result, isinstance(result, bool))
        print(bool(choose(True, n, 0)))
    test(0, 0)
    test(2, 0)
    test(3, 1)
    test(1, 3)


main()
