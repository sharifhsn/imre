from enum import Enum, StrEnum


class Level(StrEnum):
    WARNING = "warn"


class State(Enum):
    VALID = "ok"


def join(row: list[object]) -> None:
    try:
        print("result", "/".join(row))
    except TypeError as exc:
        print("bad", str(exc))


join([Level.WARNING])
join([Level.WARNING, "abc", Level.WARNING])
join(["x", State.VALID])


def show(items: list[object]) -> str:
    return "&".join(map(str, items))


print(show([Level.WARNING, State.VALID, "hello", False]))
