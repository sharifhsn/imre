from __future__ import annotations

import re
from typing import Union


class Source:
    def __init__(self, value: Union[str, bytes, re.Pattern, None]):
        self.value: Union[str, bytes, re.Pattern, None] = value

    def kind(self) -> str:
        value = self.value
        if isinstance(value, re.Pattern):
            return "pattern"
        if isinstance(value, str):
            return "text"
        if isinstance(value, bytes):
            return "binary"
        return "missing"


def supplied(text: str) -> str:
    print("subject", text)
    return text


def find(pattern: re.Pattern, text: str) -> re.Match | None:
    return pattern.search(supplied(text))


def lookup(pattern: re.Pattern[bytes], text: bytes) -> re.Match[bytes] | None:
    return pattern.fullmatch(text)


def inspect(match: re.Match | None) -> None:
    if match is None:
        print("missing")
    else:
        print(isinstance(match, re.Match), match.start(), match.end(), match.span())
        value = match.group()
        if isinstance(value, str):
            print("text", value)
        else:
            print("binary", value)


print(Source("").kind(), Source(b"").kind(), Source(None).kind())
print(Source(re.compile("a")).kind(), Source(re.compile(b"a")).kind())
inspect(find(re.compile("a+"), "baa"))
inspect(find(re.compile("a+"), "bb"))
inspect(lookup(re.compile(b"a+"), b"aaa"))
inspect(lookup(re.compile(b"a+"), b""))
try:
    inspect(find(re.compile(b"a+"), "aa"))
except TypeError as error:
    print("error", error)
