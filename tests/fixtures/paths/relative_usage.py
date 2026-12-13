import os.path
import posixpath
import shutil
from pathlib import Path

def observe(p: str) -> str:
    print("path", p)
    return p

print(os.path.relpath(start=observe("a/b"), path=observe("a/c")))
print(posixpath.relpath(Path("a/b/../c/"), Path("a")))
print(os.path.relpath("//a/..///b/c", "/b"))
print(os.path.relpath("abc", "abc/."))
print(os.path.relpath("../other", None))
print(os.path.relpath(b"\xff/a", b"\xfe"))
print(os.path.relpath(b"x"))
try:
    print(os.path.relpath(""))
except ValueError as e:
    print(e)
try:
    print(os.path.relpath("a", b"b"))  # ty: ignore[no-matching-overload]
except TypeError as e:
    print(e)

usage = shutil.disk_usage(path=Path("."))
total, used, free = usage
print(total == usage.total, used == usage.used, free == usage.free)
print(total >= used, usage[2] >= 0, total == shutil.disk_usage(b".").total)
try:
    shutil.disk_usage(b"\x00")
except ValueError as e:
    print(e)
try:
    shutil.disk_usage(b"missing-disk")
except FileNotFoundError as e:
    print(e)
