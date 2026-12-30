from typing import Final


def build() -> dict[str, str]:
    print("build")
    return {"use": "read", "save": "write"}


class Glossary:
    aliases: Final = build()

    def spell(self, key: str) -> str:
        return self.aliases[key]


a = Glossary()
b = Glossary()
print(a.spell("use"), Glossary.aliases["save"])
a.aliases["use"] = "copy"
print(b.spell("use"), Glossary.aliases["use"])
