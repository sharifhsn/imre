class Data:
    def __init__(self, x: int = 5, *, y: int = 4, **attrs: int) -> None:
        self.x = x
        self.y = y
        self.attrs: dict[str, int] = attrs

    def show(self) -> None:
        print(self.x, self.y, len(self.attrs))
        for key in self.attrs:
            print(key, self.attrs[key])


class Child(Data):
    pass


def trace(number: int) -> int:
    print(number)
    return number


def use(cls: type[Data]) -> None:
    extras = {"y": 31, "z": 2}
    cls(14, **extras).show()
    cls(trace(1), y=trace(2)).show()
    cls(one=trace(3), y=trace(4), x=trace(5), two=trace(6)).show()


use(Data)
use(Child)
