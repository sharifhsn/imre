import io
from typing import TextIO, BinaryIO, IO, Any, cast, Callable


class Proxy:
    def __init__(self, stream: BinaryIO) -> None:
        self.data = stream

    def __getattr__(self, name: str) -> Any:
        return getattr(self.data, name)

    def isatty(self) -> bool:
        return True


class Wrapper(io.TextIOWrapper):
    def __init__(self, stream: BinaryIO) -> None:
        self.proxy = stream = cast(BinaryIO, Proxy(stream))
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


def binary(f: IO[Any], default: bool = False) -> bool:
    try:
        f.write(b"")
    except Exception:
        try:
            f.write("")
            return False
        except Exception:
            pass
        return default
    return True


def find(f: IO[Any]) -> BinaryIO | None:
    if binary(f, False):
        return f
    return getattr(f, "buffer", None)


def invoke(op: Callable[[IO[Any]], BinaryIO | None], f: IO[Any]) -> None:
    result = op(f)
    if result is not None:
        print(result.isatty())


def check(f: IO[Any]) -> bool:
    result = find(f)
    if result is not None:
        print(result.isatty(), result is getattr(f, "buffer", None))
        result.write(b"x")
        return True
    return False


def use(f: IO[Any], raw: BinaryIO) -> None:
    source = choose(f, raw, True)
    print(check(source), check(f))
    source.flush()


raw = io.BytesIO()
use(io.BytesIO(), raw)
invoke(find, io.BytesIO())
print(raw.closed, repr(raw.getvalue()))
