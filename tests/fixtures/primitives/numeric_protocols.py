from typing import SupportsInt, SupportsIndex, SupportsFloat


def fallback(value: str | bytes | SupportsInt | None) -> int:
    return int(value or 0)


def integer(value: SupportsInt) -> int:
    return int(value)


def floating(value: SupportsFloat) -> float:
    return float(value)


def expand(value: SupportsIndex) -> str:
    return "a\tb".expandtabs(value)


class Count:
    def __init__(self, value: int) -> None:
        self.value = value

    def __int__(self) -> int:
        print("int")
        return self.value

    def __index__(self) -> int:
        print("index")
        return self.value + 2


class Token:
    def __index__(self) -> int:
        print("fallback")
        return 9


class Score:
    def __float__(self) -> float:
        print("float")
        return 3.5


class Wrong:
    def __int__(self) -> str:
        print("called")
        return "1"

    def __index__(self) -> int:
        print("must not run")
        return 4


def convert(item: SupportsInt) -> int:
    return int(item)


def main() -> None:
    print(fallback("13"), fallback(None), fallback(""))
    print(integer(2), floating(1.25), expand(4))
    number = Count(7)
    print(convert(number), float(number), float(Score()))
    print(int(Token()), float(Token()))
    try:
        print(int(Wrong()))
    except TypeError as error:
        print(str(error))


main()
