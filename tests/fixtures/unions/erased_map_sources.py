from io import StringIO, BytesIO


def describe(row: object) -> str:
    try:
        return "|".join(map(str, row))
    except TypeError as exc:
        return str(exc)


lines = StringIO("a\nb\n")
print(describe(lines), describe(lines))
print(describe(BytesIO(b"c\nd\n")))
print(describe({"é": 1, "中": 2}))


value = bytearray(b"abc")
print(describe(value), describe(b"de"), describe("雪"))
value.append(255)
print(describe(value), describe(bytearray()))


class Token:
    number: int

    def __init__(self, number: int) -> None:
        self.number = number


print(describe(Token(5)))
