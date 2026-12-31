import collections.abc as cabc
import enum
import typing as t

class Mark(enum.Enum):
    MISSING = object()
    FLAG = object()


MISSING: t.Literal[Mark.MISSING] = Mark.MISSING
FLAG: t.Literal[Mark.FLAG] = Mark.FLAG
Absent: t.TypeAlias = t.Literal[Mark.MISSING]
Needs: t.TypeAlias = t.Literal[Mark.FLAG]


def pick(values: list[str], n: int) -> str | cabc.Sequence[str] | Absent | Needs:
    result: str | cabc.Sequence[str] | Absent | Needs
    if n < 0:
        result = MISSING
    elif n == 0:
        result = FLAG
    elif n == 1:
        result = values.pop()
    else:
        result = ("one", "two")
    return result


for count in [-1, 0, 1, 2]:
    args = ["a", "b", "c"]
    item = pick(args, count)
    print(item, item is MISSING, FLAG is not item, args)

def choose(words: list[str]) -> str | cabc.Sequence[str] | Absent | Needs:
    return tuple(words)


print(choose(["f", "g"]))
print(choose([]))
