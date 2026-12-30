import io
from typing import BinaryIO


def one(stream: BinaryIO, size: int) -> bytes:
    read = getattr(stream, "read1", None)
    if read is not None:
        return read(size)
    return stream.read(size)


def negative(stream: BinaryIO) -> None:
    read = getattr(stream, "read1", None)
    stream.close()
    if read is not None:
        for n in [0, 1, -1, 2**70]:
            try:
                print(read(n))
            except (ValueError, OSError, OverflowError) as exc:
                print(str(exc))


negative(io.BytesIO())
with open("data.bin", "wb") as out:
    negative(out)
with open("data.bin", "rb") as inp:
    negative(inp)
