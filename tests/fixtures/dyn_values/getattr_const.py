"""hasattr and getattr with a constant name answer by the class of the value."""

from typing import Any


class Engine:
    power: int

    def __init__(self, power: int) -> None:
        self.power = power

    @property
    def doubled(self) -> int:
        return self.power * 2


class Turbo(Engine):
    boost: int

    def __init__(self, power: int, boost: int) -> None:
        super().__init__(power)
        self.boost = boost


class Sail:
    area: float
    power: int

    def __init__(self, area: float) -> None:
        self.area = area
        self.power = 0


def has_power(value: Any) -> bool:
    return hasattr(value, "power")


def has_boost(value: object) -> bool:
    return hasattr(value, "boost")


def power(value: Any) -> int:
    return getattr(value, "power")


def doubled(value: Any) -> int:
    return getattr(value, "doubled")


def boost(value: Any) -> int:
    return getattr(value, "boost", -1)


def boost_or(value: Any, log: list[str]) -> int:
    return getattr(value, "boost", announce(log, "default evaluated"))


def area(value: Any) -> float:
    if hasattr(value, "area"):
        return value.area
    return 0.0


def announce(log: list[str], text: str) -> int:
    log.append(text)
    return 7


engine = Engine(3)
turbo = Turbo(4, 9)
sail = Sail(2.5)
values: list[Any] = [engine, turbo, sail, 5, "text", None, 2.5, [1], {"k": 1}]
print([has_power(value) for value in values])
print([has_boost(value) for value in values])
print(power(engine), power(turbo), power(sail))
print(doubled(engine), doubled(turbo))
print([boost(value) for value in values])
print(area(engine), area(sail), area(None))
log: list[str] = []
print(boost_or(turbo, log), boost_or(sail, log), log)
others: list[Any] = [5, "text", None, sail]
for value in others:
    try:
        print(doubled(value))
    except AttributeError as error:
        print("AttributeError:", error)
