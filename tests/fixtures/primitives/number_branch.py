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
