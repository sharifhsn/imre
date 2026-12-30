from typing import Callable


def make(select: int) -> Callable[[int], bool]:
    print("capture", select)
    if select == 1:
        raise LookupError("stopped")
    return frozenset([select, select, select + 1]).__contains__


def next_number(value: int) -> int:
    print("needle", value)
    if value == 0:
        raise ValueError("bad needle")
    return value


def test(index: int, key: int) -> None:
    try:
        print(make(index)(next_number(key)))
    except (ValueError, LookupError) as error:
        print(str(error))


test(1, 9)
test(5, 0)
test(1 << 81, (1 << 81) + 1)
test(22, 25)
