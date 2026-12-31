BONUS = 2.5


class Counts:
    def __init__(self, n: int) -> None:
        self.n = n

    def total(self, adjust: bool) -> int | float:
        if adjust:
            value = BONUS + self.n
        else:
            value = self.n
        for _ in range(3):
            value += 1
        return value


def mark(label: str, x: int | float) -> int | float:
    print(label)
    return x


def run(a: int | float, b: int | float) -> None:
    print(a - b, 1 - a, a + 2.5, b * 4, 2.0 * a)
    print(isinstance(a + b, int))
    print(mark("left", a) * mark("right", b))


print(Counts(1).total(True))
print(Counts(9007199254740993).total(False))
run(3, 5)
run(3, -0.5)
run(-0.5, 3)
run(-0.5, -0.5)
run(9007199254740993, 2)



def convert(value: int | float) -> None:
    print(int(mark("integer", value)), float(mark("real", value)))
    print(int(value * 2))


convert(-3.75)
convert(9007199254740993)
convert(1 << 90)
convert(-0.0)


def invalid(value: int | float) -> None:
    try:
        print(int(value))
    except ValueError:
        print("not a number")
    except OverflowError:
        print("infinite")


invalid(float("nan"))
invalid(float("inf"))
