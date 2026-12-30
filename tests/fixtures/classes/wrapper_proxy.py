import io
from typing import Any, BinaryIO, cast


class Proxy:
    def __init__(self, stream: BinaryIO) -> None:
        self.data = stream

    def __getattr__(self, name: str) -> Any:
        return getattr(self.data, name)

    def readable(self) -> bool:
        print("readable")
        return self.data.readable()

    def writable(self) -> bool:
        print("writable")
        return self.data.writable()

    def seekable(self) -> bool:
        print("seekable")
        return self.data.seekable()

    def isatty(self) -> bool:
        return True


class Text(io.TextIOWrapper):
    def __init__(self, stream: BinaryIO, encoding: str = "utf-8") -> None:
        self.alias = stream = cast(BinaryIO, Proxy(stream))
        super().__init__(stream, encoding, "replace")

    def __del__(self) -> None:
        try:
            self.detach()
        except Exception:
            pass


def order() -> None:
    data = io.BytesIO(b"accept")
    try:
        Text(data, "not-a-codec")
    except LookupError as exc:
        print(str(exc))
    text = Text(data)
    print(text.readable(), text.read(), text.writable(), text.seekable())
    text.close()
    print(text.closed, data.closed)


order()


def test(data: BinaryIO, other: BinaryIO) -> None:
    out = Text(data)
    print(out.encoding, out.errors, out.buffer is out.alias)
    saved = out.alias
    out.alias = Proxy(other)
    print(out.buffer is saved, out.buffer is out.alias)
    out.write("first")
    out.flush()
    saved.data = other
    out.write("second")
    out.flush()
    print(out.detach() is saved)


first = io.BytesIO()
second = io.BytesIO()
test(first, second)
print(first.getvalue(), second.getvalue())


def write() -> None:
    data = io.BytesIO()
    text = Text(data)
    print(text.buffer is text.alias, text.buffer is text.buffer)
    print(text.readable(), text.writable(), text.seekable(), text.isatty())
    print(text.write("café"))
    text.flush()
    print(data.getvalue())
    raw = text.detach()
    print(raw is text.alias, text.buffer is None, data.closed, raw.isatty())
    try:
        print(text.writable())
    except ValueError as exc:
        print(str(exc))
    try:
        text.detach()
    except ValueError as exc:
        print(str(exc))


write()
