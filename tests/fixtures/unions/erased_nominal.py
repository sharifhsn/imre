from enum import Enum, StrEnum


class Alpha(StrEnum):
    ONE = "same"
    TWO = "two"


class Beta(StrEnum):
    TWO = "same"


class Plain(Enum):
    VALUE = "same"


def inspect(value: object) -> None:
    print(isinstance(value, str), type(value) is str, isinstance(value, StrEnum))
    print(isinstance(value, Alpha), isinstance(value, Beta))
    print(isinstance(value, Plain), isinstance(value, (Alpha, Plain)))


inspect(Alpha.ONE)
inspect(Alpha.TWO)
inspect(Beta.TWO)
inspect(Plain.VALUE)
inspect("same")
inspect(1)


class Choice(StrEnum):
    EXAMPLE = "text"


class Sibling(Enum):
    EXAMPLE = "text"


def check(value: object | None) -> None:
    print(isinstance(value, Choice), isinstance(value, str))
    if value is not None:
        print(isinstance(value, Sibling), type(value) is str)


check(Choice.EXAMPLE)
check(Sibling.EXAMPLE)
check("text")
check(None)
