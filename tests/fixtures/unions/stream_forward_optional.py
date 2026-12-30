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


def leaf(f: IO[Any]) -> bool:
    return hasattr(f, "color") or f.isatty()


def check(f: IO[Any] | None = None) -> bool:
    return f is not None and leaf(f)


def use(f: IO[Any], raw: BinaryIO) -> None:
    source = choose(f, raw, True)
    print(check(source), check(f))
    print(check(), check(None))
    source.flush()


raw = io.BytesIO()
use(io.BytesIO(), raw)
print(raw.closed, repr(raw.getvalue()))
