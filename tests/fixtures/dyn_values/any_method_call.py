"""A method called through an Any value is found by the class of the receiver."""

from typing import Any


class Dog:
    def speak(self, times: int) -> str:
        return "woof " * times

    def legs(self) -> int:
        return 4


class Robot:
    model: str

    def __init__(self, model: str) -> None:
        self.model = model

    def speak(self, times: int) -> str:
        return self.model + " beeps " + str(times)

    def reset(self) -> None:
        self.model = "reset"


class Bird:
    def speak(self, times: int) -> str:
        return "tweet"

    def legs(self) -> int:
        return 2


class Parrot(Bird):
    def speak(self, times: int) -> str:
        return "hello " * times


class Chick(Bird):
    def legs(self) -> int:
        return 1 + 1


class Stone:
    weight: int

    def __init__(self) -> None:
        self.weight = 3


def speak(value: Any, times: int) -> str:
    return value.speak(times)


def legs(value: Any) -> int:
    return value.legs()


def reset(value: Any) -> None:
    value.reset()


def count(log: list[str], value: int) -> int:
    log.append("argument " + str(value))
    return value


print(speak(Dog(), 2))
print(speak(Robot("r2"), 2))
print(speak(Bird(), 2))
print(speak(Parrot(), 2))
print(speak(Chick(), 2))
print(legs(Dog()), legs(Bird()), legs(Parrot()), legs(Chick()))
robot = Robot("mk1")
reset(robot)
print(robot.model, speak(robot, 1))
log: list[str] = []
try:
    print(speak(Stone(), count(log, 1)))
except AttributeError as error:
    print("AttributeError:", error)
try:
    print(legs(Robot("x")))
except AttributeError as error:
    print("AttributeError:", error)
try:
    print(legs(5))
except AttributeError as error:
    print("AttributeError:", error)
try:
    reset("text")
except AttributeError as error:
    print("AttributeError:", error)
try:
    print(speak(None, count(log, 2)))
except AttributeError as error:
    print("AttributeError:", error)
print(log)
