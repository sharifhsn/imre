from __future__ import annotations

import copy
from enum import Enum
from typing import Literal, TypeAlias


class Choice(Enum):
    absent = object()
    missing = absent
    prompt = object()

    def __repr__(self) -> str:
        return f"{self.__class__.__name__}.{self.name}"

    def __copy__(self) -> Choice:
        return self

    def __deepcopy__(self, memo: object) -> Choice:
        return self

    def __reduce_ex__(self, proto: object):
        return getattr, (self.__class__, self.name)


class Other(Enum):
    absent = object()


ABSENT: Literal[Choice.absent] = Choice.absent
Missing: TypeAlias = Literal[Choice.missing]


def check_missing(value: Missing) -> bool:
    return value is Choice.absent


print(ABSENT is Choice.missing, check_missing(Choice.missing))
for item in Choice:
    print(item.name, repr(item), str(item), bool(item))
    print(item.value is item.value, Choice(item.value) is item)
    print(copy.copy(item) is item, copy.deepcopy(item) is item)
print(Choice.absent is Choice.missing, Choice.missing.value is Choice.absent.value)
print(Choice.absent is Choice.prompt, Choice.absent.value is Choice.prompt.value)
print(Choice.absent.value is Other.absent.value)
print([Choice.absent, Choice.prompt])
for candidate in [object(), Other.absent.value]:
    try:
        print(Choice(candidate))
    except ValueError:
        print("unknown object")
try:
    print(Choice("0"))
except ValueError as error:
    print(error)
