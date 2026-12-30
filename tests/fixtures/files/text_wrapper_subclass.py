"""Check native storage, method overrides, kw forwarding, and destructor cleanup."""

import io
from typing import Any, BinaryIO


class NonClosing(io.TextIOWrapper):
    def __init__(
        self,
        stream: BinaryIO,
        encoding: str | None,
        errors: str | None = None,
        **options: Any,
    ) -> None:
        self.raw = stream
        super().__init__(stream, encoding, errors, **options)

    def __del__(self) -> None:
        try:
            self.detach()
        except Exception:
            pass

    def isatty(self) -> bool:
        return not self.raw.isatty()


class Owning(io.TextIOWrapper):
    def __init__(self, stream: BinaryIO) -> None:
        super().__init__(stream, "utf8")
        self.label = "owns"


def leave_scope(raw: BinaryIO) -> None:
    writer = NonClosing(raw, "utf-8", line_buffering=True, newline="\r\n")
    print(isinstance(writer, io.TextIOWrapper), isinstance(writer, io.IOBase))
    print(isinstance(writer, io.TextIOBase), isinstance(writer, io.BufferedIOBase))
    print(writer.raw is raw, writer.buffer is raw, writer.isatty(), raw.isatty())
    print(writer.line_buffering, writer.write_through, writer.encoding, writer.errors)
    print(writer.write("α\n"), raw.tell())
    print(writer.write("β"), raw.tell())


def own(raw: BinaryIO) -> None:
    reader = Owning(raw)
    print(reader.label, reader.isatty(), reader.readable())
    print(repr(reader.read(1)), repr(reader.readline()), repr(reader.read()))


out = io.BytesIO()
leave_scope(out)
print(out.closed, out.getvalue())
out.close()
data = io.BytesIO(b"abc\r\ndef")
own(data)
print(data.closed)
other = io.BytesIO()
wrapped = NonClosing(other, "ascii", errors="replace", write_through=True)
print(wrapped.write("€"), other.getvalue())
print(wrapped.detach() is other, wrapped.buffer is None, other.closed)
other.close()
last = io.BytesIO()
explicit = NonClosing(last, "ascii")
explicit.close()
print(explicit.closed, last.closed)
