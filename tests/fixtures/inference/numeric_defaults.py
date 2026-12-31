"""Mixed numeric calls keep their Python type and exact integer payload."""


class Axis:
    def __init__(self, value=0):
        self.value = value

    def square(self):
        return self.value ** 2


def scale(x=1.5) -> None:
    print(isinstance(x, int), x * 2, x / 2)


def report(a: Axis) -> None:
    print(isinstance(a.value, float), a.value, a.square())


report(Axis())
report(Axis(0.25))
report(Axis(9007199254740993))
scale()
scale(3)
scale(2.25)
