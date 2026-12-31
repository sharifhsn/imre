from io import StringIO, BytesIO
from typing import IO, Any, TextIO, BinaryIO, cast


def text(stream: TextIO) -> None:
    try:
        print("text", stream.write("é"))
    except TypeError as exc:
        print(str(exc))


def raw(stream: BinaryIO) -> None:
    try:
        print("binary", stream.write(b"hello"))
    except TypeError as exc:
        print(str(exc))


def write(stream: IO[Any]) -> None:
    text(cast(TextIO, stream))
    raw(cast(BinaryIO, stream))


t = StringIO()
b = BytesIO()
write(t)
write(b)
print(t.getvalue(), b.getvalue())
