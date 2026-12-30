from typing import Final


class Glossary:
    code: Final = 'read'
    aliases: Final = {"use": code, "save": "write"}

    def spell(self, key: str) -> str:
        return self.aliases[key]


a = Glossary()
b = Glossary()
print(a.spell("use"), Glossary.aliases["save"])
a.aliases["use"] = "copy"
print(b.spell("use"), Glossary.aliases["use"])
