"""Exercise the POSIX separator with mixed input and provider side effects."""
import os
import posixpath
from pathlib import Path
from os.path import isabs


class PathName:
    def __init__(self, path: str) -> None:
        self.path = path
        self.calls = 0

    def __fspath__(self) -> str:
        self.calls += 1
        return self.path


print(posixpath.isabs("/"))
print(posixpath.isabs(s="//server"))
print(os.path.isabs(""))
print(os.path.isabs("C:/test"))
print(isabs(b"/\xff"), isabs(b"\\file"))
print(isabs(Path("/folder")))
path = PathName("µ/Θ")
print(isabs(path), path.calls)
