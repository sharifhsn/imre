from typing import Final
import re

ALPHABET: Final = "tfFR"
PREFIX: Final = re.compile(r"^([" + ALPHABET + r"]*)(.*)$", re.DOTALL)


def show(text: str) -> None:
    match = PREFIX.match(text)
    if match is not None:
        print(repr(match.group(0)), repr(match.group(1)), repr(match.group(2)))


show("tF'line\nπ'")
show("R\n")
show("")
print(PREFIX.pattern, PREFIX.flags)
print(re.compile("a.b").fullmatch("a\nb") is None)
print(re.compile("a.b", re.S).fullmatch("a\nb") is not None)
print(re.compile(b"a.b", 16).fullmatch(b"a\nb") is not None)
print(re.search("A.B", "a\nb", re.DOTALL | re.IGNORECASE) is not None)
print(re.search("^a.b", "c\na\nb", flags=re.M | re.S) is not None)
print(re.fullmatch("a(?-s:.)b", "a\nb", flags=re.DOTALL) is None)
print(re.sub("a.b", "x", "a\nba1b", flags=re.S))
