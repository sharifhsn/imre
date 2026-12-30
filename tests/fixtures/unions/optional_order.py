class Limits:
    maximum: int | None

    def __init__(self, maximum: int | None) -> None:
        self.maximum = maximum


def replace(x: Limits, after: int | None) -> int:
    print("replace", after)
    x.maximum = after
    return 2


def run(current: Limits, alias: Limits, n: int) -> None:
    if current.maximum is not None:
        print(current.maximum > 1)
        print(current.maximum <= replace(alias, None))
        try:
            print(n < current.maximum)
        except TypeError as err:
            print(str(err))
    try:
        print(current.maximum >= replace(alias, n))
    except TypeError as err:
        print(str(err))
    if current.maximum is None or n + 1 < current.maximum:
        print("outside")


def compare(a: int | None, b: float | None) -> None:
    try:
        print(a < b)
    except TypeError as err:
        print(str(err))


def words(a: str | None, b: str | None) -> None:
    try:
        print(a >= b)
    except TypeError as err:
        print(str(err))


def octets(a: bytes | None, b: bytes) -> None:
    try:
        print(b <= a)
    except TypeError as err:
        print(str(err))


limits = Limits(3)
run(limits, limits, 4)
run(limits, Limits(7), 0)
run(Limits(None), limits, 2)
compare(3, 3.5)
compare(None, 1.0)
compare(4, None)
compare(None, None)
compare(2**100, 1.0)
words("a", "b")
words("🐍", "🐌")
words("x", None)
words(None, None)
octets(b"abc", b"def")
octets(None, b"")
