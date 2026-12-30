class Whole:
    parse = int

    def convert(self, value: str) -> int:
        return self.parse(value)


class Real:
    parse = float

    def convert(self, value: str) -> float:
        return self.parse(value)


print(Whole.parse is int, Real.parse is float, Whole().parse is int)
print(Whole().convert(" 42 "), Real().convert("-3.25"))
print(Whole.parse("101"), Real.parse("5e3"))
for s in ["1", "wrong", "3"]:
    try:
        print(Whole().convert(s))
    except ValueError as error:
        print(str(error))
