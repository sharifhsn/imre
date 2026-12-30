from io import BytesIO, StringIO
from typing import Any


def inspect(value: Any) -> None:
    a = iter(value)
    b = iter(value)
    print(a is b, iter(a) is a, a is value, value is a)
    print(repr(next(a)), repr(next(b)))


def change(value: Any, stream: StringIO) -> None:
    cursor = iter(value)
    print(cursor is stream, stream is cursor)
    stream.close()
    try:
        other = iter(cursor)
        print(other is cursor)
    except ValueError as exc:
        print(str(exc))
    try:
        print(next(cursor))
    except ValueError as exc:
        print(str(exc))


inspect(StringIO("a\nb\nc"))
inspect(BytesIO(b"one\ntwo\nthree"))
inspect([1, 2, 3])
inspect(("x", "y"))
stream = StringIO("yes")
change(stream, stream)
