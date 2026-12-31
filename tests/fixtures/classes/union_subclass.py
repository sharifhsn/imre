from typing import Union


class Parameter:
    def weight(self) -> int:
        return 3


class Option(Parameter):
    def weight(self) -> int:
        return 7


class Flag(Option):
    def weight(self) -> int:
        return 11


def weight(item: Option | Parameter) -> int:
    return item.weight()


def identify(item: Union[Parameter, Flag, Option, None]) -> int:
    if item is None:
        return -1
    if isinstance(item, Option):
        return item.weight() + 10
    return item.weight()


base = Parameter()
print(weight(base), weight(Option()), weight(Flag()))
print(identify(base), identify(Option()), identify(Flag()), identify(None))
