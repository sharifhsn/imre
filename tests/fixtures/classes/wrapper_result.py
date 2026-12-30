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


sink = io.BytesIO()
text = open_stream(sink)
print(text.isatty())
print(text.write("café"))
text.flush()
print(sink.getvalue())
