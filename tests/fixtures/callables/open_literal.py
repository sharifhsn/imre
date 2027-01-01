from typing import Literal, cast as promise

Mode = Literal["first", "second"]
Number = Literal[1, 2]
Flag = Literal[False]


def choose(mode: Mode) -> str:
    if mode == "first":
        return "one"
    if mode == "second":
        return "two"
    return "unknown " + mode


class Options:
    def __init__(self, mode: str) -> None:
        self.mode: Mode = promise(Mode, mode)

    def result(self) -> str:
        return choose(self.mode)


def increment(value: Number) -> int:
    return value + 1


def render(flag: Flag) -> str:
    return "yes" if flag else "no"


for name in ["first", "second", "third"]:
    print(Options(name).result())
print(increment(promise(val=19, typ=Number)))
print(render(promise(Flag, True)))
