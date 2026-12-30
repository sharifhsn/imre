"""An owned text layer must preserve the identity and lifetime of its binary file."""

import io
from typing import TextIO


def read_alias(stream: TextIO) -> str:
    print(isinstance(stream, io.TextIOWrapper), isinstance(stream, io.StringIO))
    return stream.readline()


print(repr(read_alias(io.StringIO("in memory"))))


data = io.BytesIO("café\r\n漢字\rfinal\n".encode("utf-8"))
reader = io.TextIOWrapper(data, encoding="utf-8")
print(reader.encoding, reader.errors, reader.line_buffering, reader.write_through)
print(reader.readable(), reader.writable(), reader.seekable(), reader.isatty())
print(isinstance(reader, io.TextIOWrapper), isinstance(reader, io.TextIOBase))
print(reader.buffer is data, reader.closed, data.closed)
print(repr(reader.read(2)), repr(reader.readline()), data.tell())
print(repr(read_alias(reader)), repr(reader.read()))
print(reader.detach() is data, reader.buffer is None, data.closed)
try:
    print(reader.closed)
except ValueError as exc:
    print(str(exc))
try:
    reader.detach()
except ValueError as exc:
    print(str(exc))
try:
    reader.close()
except ValueError as exc:
    print(str(exc))
print(reader.encoding, reader.errors)
data.close()

output = io.BytesIO()
writer = io.TextIOWrapper(
    output, encoding="utf8", line_buffering=True, newline="\r\n"
)
print(writer.write("α"), output.getvalue())
print(writer.write("X\nβ"), output.getvalue())
writer.write("pending")
print(output.getvalue())
writer.flush()
print(output.getvalue())
writer.write("end")
alias = writer.detach()
print(alias is output, output.getvalue())
alias.close()
print(output.closed)

raw = io.BytesIO()
through = io.TextIOWrapper(raw, "ascii", "replace", write_through=True)
print(through.write("£\n"), raw.getvalue())
through.close()
through.close()
print(through.closed, raw.closed, through.buffer is raw)
try:
    through.write("closed")
except ValueError as exc:
    print(str(exc))
