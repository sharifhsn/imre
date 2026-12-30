import io
from typing import TextIO, BinaryIO


class Wrapper(io.TextIOWrapper):
    def __init__(self, stream: BinaryIO) -> None:
        super().__init__(stream, "utf-8")

    def __del__(self) -> None:
        try:
            self.detach()
        except Exception:
            pass

    def isatty(self) -> bool:
        return True


def open_stream(data: BinaryIO) -> TextIO:
    return Wrapper(data)


def write(stream: BinaryIO) -> None:
    handle = open_stream(stream)
    saved = handle
    print(handle is saved)
    print(handle.write("hello"))
    print(saved.isatty())


out = io.BytesIO()
write(out)
print(out.closed, out.getvalue())
print(out.write(b"!"))
print(out.getvalue())
