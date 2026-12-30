import io
from typing import TextIO, BinaryIO, IO, Any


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


def choose(stream: IO[Any], raw: BinaryIO, wrap: bool) -> TextIO:
    if wrap:
        return open_stream(raw)
    return stream


def from_caller(stream: IO[Any], raw: BinaryIO, wrap: bool) -> TextIO:
    return choose(stream, raw, wrap)


def identity(source: IO[Any], data: BinaryIO) -> None:
    chosen = choose(source, data, False)
    print(source is chosen, chosen is source)


raw = io.BytesIO(b"abc")
text = io.StringIO("hello")
mixed = from_caller(text, raw, True)
print(mixed.encoding, mixed.errors, mixed.read(1), mixed.closed)
kept = from_caller(text, raw, False)
print(kept.encoding, kept.read(), text.tell())
binary = choose(io.BytesIO(b"alternate"), raw, False)
print(binary.read())
print(kept is text, kept is raw, text is kept)
other = choose(raw, raw, False)
print(other is raw, other is kept, raw is other)
print(mixed is raw, mixed is other)
identity(text, raw)
identity(raw, raw)
raw.close()
closed = choose(raw, raw, False)
print(closed is raw, closed.closed)
