import io
from typing import BinaryIO


def first(stream: BinaryIO) -> bytes:
    method = getattr(stream, "read1", None)
    if True:
        return method(1)
    return b""


print(first(io.BytesIO()))


def count() -> int:
    print("argument")
    return 1


def read(stream: BinaryIO) -> None:
    method = getattr(stream, "read1", None)
    try:
        print("out", method(count()))
    except TypeError as exc:
        print("error", str(exc))


read(io.BytesIO(b"version"))
with open("in.bin", "wb") as f:
    f.write(b"disk")
with open("in.bin", "rb") as f:
    read(f)
with open("in.bin", "rb", buffering=0) as f:
    read(f)
