from typing import Any
from io import BytesIO, StringIO


def text(value: Any, stream: StringIO) -> None:
    a = iter(value)
    b = iter(value)
    print(repr(next(a)), repr(next(b)), repr(stream.readline()))
    stream.close()
    try:
        print(next(a))
    except ValueError as exc:
        print(str(exc))


def binary(value: Any, stream: BytesIO) -> None:
    a = iter(value)
    b = iter(value)
    print(repr(next(a)), repr(next(b)), repr(stream.readline()))
    stream.close()
    try:
        print(next(a))
    except ValueError as exc:
        print(str(exc))


s = StringIO("one\ntwo\nthree")
text(s, s)
b = BytesIO(b"one\ntwo\nthree")
binary(b, b)
