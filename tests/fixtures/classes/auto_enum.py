import enum
from enum import Enum, auto as choose


class Phase(Enum):
    start = choose()
    again = start
    largest = 8
    lower = 2
    duplicate = 8
    next = enum.auto()
    same_next = next
    finish = choose()


class Offset(Enum):
    zero = 0
    one = choose()


print(Phase.start.name, Phase.start.value, bool(Phase.start))
print(Phase.again is Phase.start, Phase.duplicate is Phase.largest)
print(Phase.lower.value, Phase.next.value, Phase.finish.value)
print(Phase.same_next.name, Phase(9) is Phase.next, Phase(10).name)
print(Offset(1) is Offset.one, Offset.zero.value)
