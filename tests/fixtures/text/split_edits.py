from io import StringIO
from typing import TextIO


def rewrite(s: str) -> str:
    parts = s.split("|")
    a = parts[0]
    c = parts[2]
    parts[2] = a + "|"
    parts[0] = c
    parts[2] = parts[2] + parts[0]
    return "|".join(parts)


for text in ["", "x|", "||", "|a||", "🙂|é|\0|z|", "a|b|c" + "|extra" * 100]:
    print(len(text) == 0, len(text) != 0)
    try:
        print(repr(rewrite(text)))
    except IndexError:
        print("missing field")


def alias(text: str) -> str:
    parts = text.split("|")
    original = parts[1]
    other = parts
    parts[1] = original + "!"
    other.append("?")
    return "|".join(parts)


print(alias("first|second"))


def renumber(s: str, output: TextIO, names: dict[str, int]) -> None:
    fields = s.split("|")
    if fields[0] not in names:
        names[fields[0]] = -1
    if fields[1] not in names:
        names[fields[1]] = 2**100
    fields[0] = str(names[fields[0]])
    fields[1] = str(names[fields[1]])
    output.write("|".join(fields) + "\n")


with StringIO() as output:
    names: dict[str, int] = {}
    for row in ["abc|🙂|tail", "abc|abc", "other", "🙂|abc|"]:
        try:
            renumber(row, output, names)
        except IndexError:
            print(names["other"])
    print(output.getvalue())
