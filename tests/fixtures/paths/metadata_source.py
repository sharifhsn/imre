"""The three POSIX module spellings share CPython's metadata functions."""

import genericpath
import os
from os.path import getmtime
from pathlib import Path
import posixpath


def observe(path: str | bytes | Path) -> None:
    stat = os.stat(path)
    print(genericpath.getsize(path) == stat.st_size)
    print(os.path.getatime(path) == stat.st_atime)
    print(posixpath.getctime(filename=path) == stat.st_ctime)
    print(getmtime(path) == stat.st_mtime)


def follow() -> bool:
    print("follow")
    return True


def name() -> str | bytes:
    print("name")
    return b"."


observe(".")
observe(b".")
observe(Path("."))
print(os.stat(follow_symlinks=follow(), path=name()).st_mode == os.lstat(".").st_mode)
try:
    print(os.path.getsize("definitely-missing"))
except FileNotFoundError:
    print("missing")
