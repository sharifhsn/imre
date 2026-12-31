from functools import partial


def noted(value: int) -> int:
    print("bound", value)
    return value


class Printer:
    def __init__(self, base: int) -> None:
        self.base = base
        self.ready: int
        self.__post_init__()

    def __post_init__(self) -> None:
        self.ready = self.base + 1
        operation = self.format_value
        self.pair = partial(operation, right=noted(3), left=noted(2))
        self.other = partial(operation, left=8, right=9)
        self.single = self.show

    def format_value(self, value: int, left: int, right: int) -> int:
        return self.ready + 100 * left + 10 * value + right

    def show(self, value: int) -> int:
        return self.ready + value


def exercise() -> None:
    printer = Printer(4)
    earlier = printer.pair
    print(printer.single(1), printer.pair(1), printer.other(1))
    print(printer.pair is earlier, printer.single is printer.single)
    printer.ready = 20
    print(earlier(2))
    printer = Printer(6)
    print(earlier(3), printer.pair(3))


exercise()
