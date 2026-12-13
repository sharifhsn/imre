import tables
from tables import FIRST, NAMES, PAIRS, SECOND


def spell(spelling):
    return spelling


def first() -> int:
    return FIRST


def second() -> int:
    return SECOND


def names() -> int:
    return len(NAMES)


def third() -> int:
    return tables.SECOND + 1


def pairs() -> int:
    return len(PAIRS)


print(first(), second(), names(), third(), pairs())
