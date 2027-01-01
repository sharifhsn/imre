import re


def compiled(new: str) -> None:
    pattern = "(a)"
    pattern = new
    value = re.compile(pattern)
    print(value.pattern, value.flags, value.match("bc") is not None, value.match("aa") is not None)


def make(text: str) -> str:
    print("make", text)
    return text + "$"


def flags(source: str) -> None:
    value = re.compile(make(source), re.IGNORECASE | re.MULTILINE)
    print(value.pattern, value.flags, value.search("bZ\nBc\n") is not None)
    dots = re.compile(source, re.DOTALL)
    print(dots.match("B\n") is not None)


def binary(source: bytes) -> None:
    value = re.compile(source)
    print(value.pattern, value.flags, value.match(b"\xff") is not None, value.match(b"b") is not None)


def choice(source: str | bytes) -> bool:
    value: re.Pattern = re.compile(source)
    return hasattr(value, "match")


def invalid(source: str) -> None:
    try:
        re.compile(source)
        print("missed")
    except re.PatternError:
        print("invalid")


compiled("b.")
compiled("a+")
flags("B.")
binary(b"\xff+")
binary(b"b")
print(choice("x"), choice(b"y"))
invalid("[")
invalid("*")
invalid("(")
