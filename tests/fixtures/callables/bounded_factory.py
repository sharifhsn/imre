from typing import TypeVar


class Record:
    def __init__(self, value: int) -> None:
        self.value = value

    def read(self) -> int:
        return self.value


class Derived(Record):
    def read(self) -> int:
        return self.value + 5


Row = TypeVar("Row", bound=Record)


def make(value: int, cls: type[Row] | None = None) -> Row:
    if cls is None:
        return Record(value)
    return cls(value)


def echo(row: Row) -> Row:
    return row


print(make(5).read(), make(6, Record).read(), make(7, Derived).read())
print(echo(Derived(2)).read())
