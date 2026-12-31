from dataclasses import dataclass
from typing import Union


@dataclass(frozen=True)
class Match(object):
    __slots__ = ["include", "index", "directory"]
    include: bool
    index: int
    directory: bool


@dataclass(frozen=True)
class Detail(Match):
    __slots__ = ["regex"]
    regex: Union[str, bytes]


def run() -> None:
    p = Match(True, 10, False)
    t = Detail(True, 12, False, "a+")
    b = Detail(False, 0, True, b"b+")
    print(p)
    print(t)
    print(b)
    print(t.index, t.directory, t.include)
    print(Match.__slots__, Detail.__slots__)
    names = Detail.__slots__
    names.append("later")
    print(Detail.__slots__)
    print(Match.__slots__)
    print(Detail(True, 12, False, "a+") == t)


run()
