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


def show(item: str | cabc.Sequence[str] | Absent | Needs) -> None:
    if isinstance(item, Mark):
        print("flag", item is Mark.FLAG)
    elif isinstance(item, str):
        print("text", item.strip())
    else:
        print("words", len(item), item[0])


show(" x ")
show(("a", "b"))
show(["foo"])
show(Mark.MISSING)
show(Mark.FLAG)
