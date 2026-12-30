from collections.abc import Mapping
from enum import Enum, StrEnum


def read(data: Mapping[object, str]) -> None:
    print(len(data), bool(data), "x" in data, 3 in data, b"x" in data)
    print(data[True], data[1], data.get(False, "none"), data[None])
    print(data.get("x", "missing"), data.get(b"x", "missing"))
    for original, normalized in data.items():
        print(original, normalized)
    print(" / ".join(data.values()))
    try:
        print(data["bad"])
    except KeyError as err:
        print("missing", str(err))


read({True: "yes", 1: "integer", None: "null", "x": "text", b"x": "bytes", 0: "zero"})


class Token(Enum):
    A = "red"
    B = "blue"


class Color(StrEnum):
    RED = "red"
    BLUE = "blue"


def colors(data: Mapping[object, str]) -> None:
    print(len(data), data[Token.A], data[Color.RED], data["red"])
    print(Token.B in data, Color.BLUE in data, "blue" in data)
    for key, value in data.items():
        print(key, value)


colors({Color.RED: "a", Token.A: "b", "red": "c", Color.BLUE: "d"})


def typed(data: Mapping[int, str]) -> None:
    print(len(data), 1 in data, 2 not in data)
    print(data.get(1, "a"), data.get(2, "no"), data[1])
    for key in data:
        print(key)
    for key, value in data.items():
        print(key, value)
    for v in data.values():
        print(v)
    try:
        print(data[99])
    except KeyError as e:
        print("missing", str(e))


typed({1: "yes", 0: "no"})


def binary(data: Mapping[bytes, int]) -> None:
    print(data[b"x"], data.get(b"none", 123), b"x" in data)
    for key, value in data.items():
        print(key, value)


binary({b"x": 1, b"z": 2})


def normalize(choices: tuple[str, ...]) -> Mapping[object, str]:
    return {original: original.casefold() for original in choices}


result = normalize(("Alpha", "Straße", "İ", "Σς", "ﬃ", "Alpha"))
print(len(result), result["Alpha"])
for original, normalized in result.items():
    print(original, normalized)
print(" ".join(result.values()))


try:
    print("case".casefold("args"))
except TypeError as error:
    print(str(error))
