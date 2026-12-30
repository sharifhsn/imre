# These buffered files expose cleanup of module owners and failed RHS temporaries.
# ruff: noqa: SIM115
from typing import TextIO

EARLIER = open("earlier.txt", "w", encoding="utf-8")
EARLIER.write("earlier buffer")


def buffered(path: str) -> TextIO:
    stream = open(path, "w", encoding="utf-8")
    stream.write("temporary buffer")
    return stream


def fail() -> TextIO:
    raise ValueError("initializer failed")


class Log:
    stream: TextIO

    def __init__(self, path: str):
        self.stream = buffered(path)


active = Log("rotated.txt")
active = Log("active.txt")
with open("rotated.txt", "r", encoding="utf-8") as saved:
    print(saved.read())

BROKEN = [buffered("temporary.txt"), fail()]
