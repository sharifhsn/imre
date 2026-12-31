import io
from tempfile import TemporaryFile
from typing import BinaryIO


def one(stream: BinaryIO, size: int) -> bytes:
    read = getattr(stream, "read1", None)
    if read is not None:
        return read(size)
    return stream.read(size)


def example(stream: BinaryIO) -> None:
    print(one(stream, 0), one(stream, 2))
    print(stream.read(1), len(one(stream, 200000)), stream.tell())
    print(len(one(stream, -2)), stream.tell(), one(stream, 1))


payload = b"abcd" * 40000
example(io.BytesIO(payload))
with open("data.bin", "wb") as output:
    output.write(payload)
with open("data.bin", "rb") as data:
    example(data)
with TemporaryFile() as both:
    both.write(payload)
    both.seek(0)
    example(both)
with open("data.bin", "rb", buffering=0) as raw:
    example(raw)
