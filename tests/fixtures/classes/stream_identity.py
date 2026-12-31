from io import BytesIO, StringIO
from typing import Any, IO, TextIO


def compare(left: IO[Any], right: IO[Any]) -> None:
    print(left is iter(left), left is right, right is not left)
    line = next(iter(left))
    if isinstance(line, bytes):
        print("bytes", line)
    else:
        print("text", line.strip())


def optional(item: IO[Any] | None, source: IO[Any]) -> None:
    print(item is source, item is not source)


with open("sample", "w") as out:
    out.write("abc\ndef\n")
with open("sample") as a:
    with open("sample", "rb") as b:
        compare(a, a)
        compare(b, a)
        optional(None, a)
        optional(a, a)
s = StringIO("one\ntwo\n")
bstream = BytesIO(b"three\nfour\n")
compare(s, s)
compare(bstream, s)


def check(a: IO[Any], b: TextIO, c: StringIO) -> None:
    print(a is b, a is c, a is not iter(b), c is not a)


x = StringIO("one")
y = StringIO("two")
check(x, x, x)
check(x, x, y)
check(x, y, y)
