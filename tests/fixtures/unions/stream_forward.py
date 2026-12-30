import io
from typing import IO, Any, TextIO, BinaryIO, cast


def compatible(stream: TextIO, attr: str, value: str | None) -> bool:
    actual = getattr(stream, attr, None)
    return value == actual


def accepts(stream: TextIO) -> bool:
    return compatible(stream, "encoding", "utf-8") and compatible(stream, "errors", "strict")


def binary(s: BinaryIO) -> bool:
    return isinstance(s.read(0), bytes)


def inspect(stream: IO[Any]) -> None:
    print(accepts(cast(TextIO, stream)), binary(cast(BinaryIO, stream)))


inspect(io.BytesIO())
inspect(io.StringIO())
inspect(io.TextIOWrapper(io.BytesIO(), encoding="utf-8"))
