TRACE: list[str] = []


def mark(name: str) -> int:
    TRACE.append(name)
    return len(TRACE)


class Base:
    leftover: int

    def __init__(self) -> None:
        entered = mark("Base")
        self.leftover = 7

    def describe(self) -> list[str]:
        return ["Base"]

    def close(self) -> None:
        TRACE.append("close Base")


class Left(Base):
    left: int

    def __init__(self, left: int = 1) -> None:
        entered = mark("Left")
        super().__init__()
        self.left = left

    def describe(self) -> list[str]:
        return ["Left"] + super().describe()

    def close(self) -> None:
        TRACE.append("close Left")
        super().close()


class Right(Base):
    right: int

    def __init__(self, right: int = 2) -> None:
        entered = mark("Right")
        super().__init__()
        self.right = right

    def describe(self) -> list[str]:
        return ["Right"] + super().describe()

    def close(self) -> None:
        TRACE.append("close Right")
        super().close()


class Diamond(Left, Right):
    name: str

    def __init__(self, name: str) -> None:
        entered = mark("Diamond")
        super().__init__()
        self.name = name

    def describe(self) -> list[str]:
        return ["Diamond"] + super().describe()


class Swapped(Right, Left):
    pass


class Plain:
    def describe(self) -> list[str]:
        return ["Plain"]

    def close(self) -> None:
        TRACE.append("close Plain")


class LoggingMixin(Plain):
    def describe(self) -> list[str]:
        return ["Logging"] + super().describe()

    def close(self) -> None:
        TRACE.append("close Logging")
        super().close()


class Logged(LoggingMixin, Diamond):
    pass


class Explicit(Left, Right):
    def __init__(self, left: int, right: int) -> None:
        entered = mark("Explicit")
        Left.__init__(self, left)
        Right.__init__(self, right)


class Deeper(Diamond):
    depth: int

    def __init__(self) -> None:
        super().__init__("deeper")
        self.depth = mark("Deeper")

    def close(self) -> None:
        TRACE.append("close Deeper")
        super().close()


class Helper:
    def help(self) -> str:
        return "help"


class Extra(Diamond, Helper):
    def describe(self) -> list[str]:
        return ["Extra"] + super().describe()


class Quiet(Swapped):
    def close(self) -> None:
        TRACE.append("close Quiet")
        super().close()


def trace() -> str:
    text = " ".join(TRACE)
    TRACE.clear()
    return text


def right_of(value: Right) -> int:
    return value.right


def told(value: Base) -> str:
    return ",".join(value.describe())


diamond = Diamond("d")
print(trace())
print(diamond.describe(), diamond.left, diamond.right, diamond.leftover, diamond.name)
diamond.close()
print(trace())
print(right_of(diamond), told(diamond))
print(isinstance(diamond, Left), isinstance(diamond, Right), isinstance(diamond, Base))

swapped = Swapped()
print(trace())
print(swapped.describe(), swapped.left, swapped.right, swapped.leftover)
swapped.close()
print(trace())
print(right_of(swapped), told(swapped))

logged = Logged("l")
print(trace())
print(logged.describe(), logged.name, logged.left, logged.right)
logged.close()
print(trace())
print(told(logged), isinstance(logged, LoggingMixin), isinstance(logged, Diamond))

explicit = Explicit(5, 6)
print(trace())
print(explicit.describe(), explicit.left, explicit.right, explicit.leftover)
explicit.close()
print(trace())

deeper = Deeper()
print(trace())
print(deeper.describe(), deeper.name, right_of(deeper), deeper.depth)
deeper.close()
print(trace())

plain = Left(9)
print(trace())
print(plain.describe(), plain.left, told(plain))
plain.close()
print(trace())

mixin = LoggingMixin()
print(mixin.describe())
mixin.close()
print(trace())


extra = Extra("e")
print(trace())
print(extra.describe(), extra.help(), extra.right, told(extra))
extra.close()
print(trace())
quiet = Quiet()
print(trace())
quiet.close()
print(trace(), right_of(quiet), told(quiet))
