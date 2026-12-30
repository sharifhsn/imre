import abc
from typing import Final


class Format(metaclass=abc.ABCMeta):
    __slots__ = ()

    @abc.abstractmethod
    def spell(self, key: str) -> str:
        ...


class Glossary(Format):
    __slots__ = ("tag",)
    aliases: Final[dict[str, str]] = {"use": "read", "save": "write"}

    def __init__(self, tag: str):
        self.tag = tag

    def spell(self, key: str) -> str:
        return self.tag + self.aliases[key]


a = Glossary("A")
b = Glossary("B")
print(a.spell("use"), Glossary.aliases["save"])
a.aliases["use"] = "copy"
print(b.spell("use"), Glossary.aliases["use"])
