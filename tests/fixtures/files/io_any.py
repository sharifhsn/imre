"""Keep text and bytes distinct through one native stream field."""

import io
from typing import Any, IO


class Holder:
    def __init__(self, file: IO[Any]) -> None:
        self.file = file

    def close(self) -> None:
        self.file.close()


def select(stream: IO[Any]) -> IO[Any]:
    print("selected")
    return stream


def describe(stream: IO[Any] | None) -> None:
    if stream is None:
        print("absent")
        return
    print(isinstance(stream, io.IOBase), isinstance(stream, io.TextIOBase))
    print(isinstance(stream, io.BufferedIOBase), isinstance(stream, io.RawIOBase))
    print(isinstance(stream, io.StringIO), isinstance(stream, io.BytesIO))
    print(bool(stream), stream.closed)
    if not stream.closed:
        print(stream.readable(), stream.writable(), stream.seekable(), stream.isatty())


def consume(stream: IO[Any]) -> None:
    holder = Holder(stream)
    describe(holder.file)
    first = select(holder.file).readline()
    print(isinstance(first, str), repr(first))
    rest = holder.file.read()
    print(isinstance(rest, bytes), repr(rest))
    holder.file.flush()
    holder.close()
    holder.close()
    describe(stream)
    try:
        stream.read()
    except ValueError:
        print("read after close")


def queries(stream: IO[Any]) -> None:
    describe(stream)
    stream.close()
    try:
        print(stream.readable())
    except ValueError as error:
        print(str(error))
    try:
        print(stream.writable())
    except ValueError as error:
        print(str(error))
    try:
        print(stream.isatty())
    except ValueError as error:
        print(str(error))


describe(None)
queries(io.StringIO())
queries(io.BytesIO())
queries(open("writer.txt", "w", encoding="utf-8"))
queries(open("writer.txt", "r", encoding="utf-8"))
text = io.StringIO("abc\nΩ")
consume(text)
print(text.closed)
raw = io.BytesIO(b"first\n\x00last")
consume(raw)
print(raw.closed)
wrapped = io.TextIOWrapper(io.BytesIO(b"first\r\nsecond"), encoding="utf-8")
consume(wrapped)
with open("stream.bin", "wb") as target:
    target.write(b"one\ntwo")
consume(open("stream.bin", "r", encoding="utf-8"))
consume(open("stream.bin", "rb"))
consume(open("stream.bin", "rb", buffering=0))
