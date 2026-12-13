class Reader:
    KNOWN = frozenset({"short", "名"})

    def parse(self, text: str) -> tuple[str, list[str]]:
        parts = text.split("+")
        if parts[-1] in self.KNOWN:
            return parts[-1], parts[:-1]
        return text, []


def copy(reader: Reader, text: str) -> list[str]:
    tag, fields = reader.parse(text)
    return [tag] + fields


reader = Reader()
for key in ("a+b+short", "a+b+short", "?", "", "1+名", "1+名", "z" * 70 + "+short"):
    result = copy(reader, key)
    result.append("new")
    print(result)
    tag, fields = reader.parse(key)
    fields.append("changed")
    print(fields)
    print(copy(reader, key))


def label(number: int) -> str:
    return str(number)


for n in [0, 0, 0, -8712, -8712, 1 << 100, -8712, 5, 6]:
    print(label(n))
