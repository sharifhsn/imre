from typing import Final


class Glossary:
    aliases: Final = {"use": "read", "save": "write"}

    backup: Final = aliases

    def spell(self, key: str) -> str:
        return self.backup[key]


a = Glossary()
b = Glossary()
print(a.spell("use"), Glossary.aliases["save"])
a.aliases["use"] = "copy"
print(b.spell("use"), Glossary.aliases["use"])
