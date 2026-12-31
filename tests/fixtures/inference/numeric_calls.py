"""Widen unannotated numeric arguments without rounding the integer arm."""
import math


def length(value):
    print(isinstance(value, int), math.sqrt(value ** 2))


def other(value):
    print(math.fabs(value), math.sin(value))


def logarithm(value):
    print(math.log2(value))


def once(value: int | float) -> int | float:
    print("take")
    return value


def outer(value: int | float):
    print(math.sqrt(once(value)))


length(3)
length(0.25)
other(value=0.0)
other(value=0)
logarithm(2 ** 1500)
logarithm(0.25)
outer(16)
outer(1.0)
