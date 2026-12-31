import abc
import typing as t


T = t.TypeVar("T")


class Choice(t.Generic[T], abc.ABC):
    label: str


class Boolean(Choice[bool]):
    label: str = "boolean"
    states: dict[str, bool] = {"yes": True, "no": False}
    aliases: list[str] = ["y", "n"]

    def read(self, text: str) -> bool:
        return self.states[text]


left = Boolean()
right = Boolean()
print(left.label, left.read("yes"), right.read("no"))
left.states["extra"] = True
Boolean.aliases.append("extra")
print(right.states["extra"], Boolean.states["extra"], right.aliases)
print(left.states is right.states, left.aliases is Boolean.aliases)
