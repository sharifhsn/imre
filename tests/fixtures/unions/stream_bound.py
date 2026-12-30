import io
from typing import BinaryIO


def lookup() -> None:
    print("fallback")


def check(source: BinaryIO) -> None:
    read = getattr(source, "readable", lookup())
    write = getattr(source, "writable", None)
    seek = getattr(source, "seekable", None)
    if read is not None and write is not None and seek is not None:
        print(read(), write(), seek())
        source.close()
        try:
            print(read())
        except ValueError as exc:
            print(str(exc))


check(io.BytesIO())
with open("data.bin", "wb") as out:
    check(out)
with open("data.bin", "rb") as fp:
    check(fp)
