import io
import typing as t
import sys


def identify(f: t.IO[t.Any]) -> None:
    print(f.__class__.__module__, f.__class__.__name__, f.__class__.__qualname__)


def once() -> t.IO[t.Any]:
    print("called")
    return io.BytesIO()


print(once().__class__.__name__)
identify(sys.stdin)
identify(io.StringIO())
identify(io.TextIOWrapper(io.BytesIO(), encoding="utf-8"))
with open("path", "wb") as raw:
    identify(raw)
identify(raw)
with open("path", "r+b") as reader:
    identify(reader)
with open("path", "rb") as other:
    identify(other)
with open("path", "r") as text:
    identify(text)

print(hasattr(once(), "unassigned"))
print(hasattr(once(), "writable"))
print(hasattr(io.StringIO(), "read"))
