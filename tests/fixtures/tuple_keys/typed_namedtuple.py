from dataclasses import dataclass
from typing import NamedTuple, Self


type Label = tuple[str, int]


class Item(NamedTuple):
    name: str
    value: int = 1

    @classmethod
    def parse(cls, text: str) -> Self:
        name, value = text.split("=")
        return cls(name, int(value))

    def label(self) -> Label:
        return (self.name, self.value)

    def __str__(self) -> str:
        return f"{self.name}={self.value}"


@dataclass(frozen=True)
class Rank:
    tag: str | None = None

    def __lt__(self, other) -> bool:
        if self.tag == "fail":
            raise ValueError("bad rank")
        return (self.tag or "") < (other.tag or "")

    def __gt__(self, other) -> bool:
        return (self.tag or "") > (other.tag or "")


class Key(NamedTuple):
    rank: Rank
    item: Item


def exercise() -> None:
    parsed = Item.parse("name=1")
    d: dict[Item, int] = {parsed: 3}
    print(str(parsed), f"{parsed!r} {parsed}", d[Item(name="name")])
    print(parsed.label())
    # Unequal ranks with tied ordering must stop the comparison at rank.
    a = Key(Rank(), Item("x"))
    b = Key(Rank(""), Item("y"))
    c = Key(Rank(), Item("y"))
    print(a < b, a > b, a < c, c > a)
    print((False, b) < (True, a))
    try:
        print(Key(Rank("fail"), Item("x")) < a)
    except ValueError as exc:
        print(str(exc))


exercise()
