from typing import TYPE_CHECKING
if TYPE_CHECKING:
    from typing import Final


class Glossary:
    aliases: Final = {"use": "read", "save": "write"}

    def spell(self, key: str) -> str:
        return self.aliases[key]


a = Glossary()
b = Glossary()
print(a.spell("use"), Glossary.aliases["save"])
a.aliases["use"] = "copy"
print(b.spell("use"), Glossary.aliases["use"])
