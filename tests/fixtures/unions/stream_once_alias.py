import io
from typing import BinaryIO


def one(stream: BinaryIO, size: int) -> bytes:
    read = getattr(stream, "read1", None)
    if read is not None:
        return read(size)
    return stream.read(size)


def main() -> None:
    stream = io.BytesIO(b"abcdef")
    first = getattr(stream, "read1", None)
    if first is not None:
        print(first(2), stream.read(1), first(2), first(-1), first(4))
    raw = open("raw.data", "wb")
    raw.close()
    with open("raw.data", "rb", buffering=0) as unbuffered:
        print(getattr(unbuffered, "read1", None) is None)


main()
