import io
import typing as t


class Reader:
    def __init__(self, stream: t.BinaryIO) -> None:
        self.label = "one"
        self.inner = stream

    def __getattr__(self, name: str) -> t.Any:
        return getattr(self.inner, name)


class Outer:
    def __init__(self, stream: Reader) -> None:
        self.inner = stream
        self.marker = "two"

    def __getattr__(self, name: str) -> t.Any:
        return getattr(self.inner, name)


def unwrap(f: t.IO[t.Any]) -> str:
    n = 0
    while isinstance(f, (Reader, Outer)):
        print(isinstance(f, Reader), isinstance(f, Outer))
        f = f.inner
        n += 1
    print(n, f.__class__.__module__, f.__class__.__qualname__)
    return f.__class__.__name__


buffer = io.BytesIO(b"data")
wrapped = Reader(buffer)
print(unwrap(buffer))
print(unwrap(io.StringIO()))
print(unwrap(wrapped))
print(unwrap(Outer(wrapped)))
print(buffer.read())
print(unwrap(Outer(Reader(io.BytesIO()))))
