import os
from pathlib import Path


class Name:
    def __init__(self, spelling: str | bytes):
        self.spelling = spelling
        self.count = 0

    def __fspath__(self) -> str | bytes:
        self.count += 1
        return self.spelling


def show(value: str | bytes | Path) -> None:
    print(repr(os.path.basename(value)), repr(os.path.dirname(value)))


def use(value: Name) -> None:
    print(repr(os.path.basename(value)), value.count)
    print(repr(os.path.dirname(value)), value.count)


show(b"//\xff/x/")
show(Path("a//b/"))
show("///\x00/猫")
show(b"hello")
use(Name("a///ä"))
use(Name(b"\xfe/\xff"))


def display(value: str | bytes | Path, short: bool) -> str:
    if short:
        value = os.path.basename(value)
    else:
        value = os.fspath(value)
    if isinstance(value, bytes):
        value = value.decode("utf-8", "replace")
    else:
        value = value.upper()
    return value


print(display(Path("α/b"), False), display(b"a/\xff", True))
