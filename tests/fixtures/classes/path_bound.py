from dataclasses import dataclass
from typing import Generic, Optional, TypeVar, Union
from pathlib import Path
import os

StrPath = Union[str, os.PathLike[str]]
T = TypeVar("T", bound=StrPath)


@dataclass(frozen=True)
class Result(Generic[T]):
    __slots__ = ("file", "include", "index")
    file: T
    include: Optional[bool]
    index: Optional[int]


a = Result("one.txt", None, 1)
b = Result(Path("two.txt"), True, None)
print(a)
print(b)
print(a.file, b.file, b.include, a.index)
print(str(b.file), str(a.file), Path("three"))
print(b.file, end="|")
print(a.file)
print(a == Result("one.txt", None, 1), a == b)
