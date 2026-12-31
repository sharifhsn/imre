import enum


class Phase(enum.IntEnum):
    zero = 0
    begin = 10
    mark = 2
    alias = 10
    mirror = mark
    fresh = enum.auto()

    def __repr__(this) -> str:
        return f"Phase.{this.name}"


print(f"{Phase.begin:#x} {Phase.fresh:04x}")
