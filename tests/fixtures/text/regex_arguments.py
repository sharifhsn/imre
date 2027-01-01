import re


def argument(value: str | bytes) -> str | bytes:
    print("subject")
    return value


def receiver(pattern: re.Pattern) -> re.Pattern:
    print("pattern")
    return pattern


def offset(value: int) -> int:
    print("position", value)
    return value


def check(pattern: re.Pattern, text: str | bytes) -> None:
    try:
        print(receiver(pattern).search(argument(text)) is not None)
    except TypeError as error:
        print(str(error))
    try:
        print(receiver(pattern).match(pos=offset(1), string=argument(text), endpos=offset(2)) is not None)
    except TypeError as error:
        print(str(error))
    try:
        print(receiver(pattern).fullmatch(argument(text), offset(0), offset(1)) is not None)
    except TypeError as error:
        print(str(error))


check(re.compile("x"), "ax")
check(re.compile(b"x"), b"xa")
check(re.compile("x"), b"x")
check(re.compile(b"x"), "x")
