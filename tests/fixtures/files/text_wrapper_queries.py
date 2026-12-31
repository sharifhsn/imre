"""A closed buffered file keeps its unsupported direction constant-false."""

import io
from typing import BinaryIO


def query(file: BinaryIO) -> None:
    print(file.readable(), file.writable(), file.seekable(), file.isatty())
    stream = io.TextIOWrapper(file, "utf-8")
    stream.close()
    try:
        print(file.readable())
    except ValueError as exc:
        print(str(exc))
    try:
        print(stream.writable())
    except ValueError as exc:
        print(str(exc))
    try:
        print(file.seekable())
    except ValueError as exc:
        print(str(exc))
    try:
        print(stream.isatty())
    except ValueError as exc:
        print(str(exc))


query(io.BytesIO())
query(open("test.txt", "wb"))
query(open("test.txt", "rb"))
query(open("test.txt", "rb", buffering=0))

with open("raw.bin", "wb") as output:
    output.write(b"abc\ndef")
with open("raw.bin", "rb", 0) as reader:
    print(isinstance(reader, io.RawIOBase), isinstance(reader, io.BufferedIOBase))
    print(reader.read(1), reader.tell(), reader.readline(), reader.tell())
    print(reader.read(-2), reader.seek(1), reader.read(2))
