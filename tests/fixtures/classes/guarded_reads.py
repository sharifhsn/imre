"""Only the first read after a proven inert prefix inherits presence."""

import enum


class Mark(enum.IntEnum):
    word = 1
    line = 2
    end = 3


class Missing(Exception):
    pass


class Item:
    def __init__(self, code: int):
        self.code = code


class Source:
    def __init__(self, quote: str | None):
        self.quote = quote

    def width(self) -> int:
        assert self.quote is not None
        for i in range(len(self.quote)):
            return i + 7
        return 0

    def matches(self, c: str) -> bool:
        assert self.quote is not None
        if (c == "x" or c == "y") and len(self.quote) == 1:
            return True
        return False


def take(code: int) -> Item:
    if code == 0:
        raise Missing
    return Item(code)


def step(mark: Mark, code: int):
    if mark not in (Mark.word, Mark.line):
        try:
            item = take(code)
        except Missing:
            item = None
        if item is not None:
            print(item.code)
            return
    print("empty")


for token in (Mark.word, Mark.line, Mark.end):
    step(token, 0)
    step(token, 4)
for text in ("", "a", "xy"):
    source = Source(text)
    print(source.width(), source.matches("x"), source.matches("z"))
