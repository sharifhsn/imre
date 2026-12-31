"""Incremental decoding and exact newline boundaries across binary read-ahead."""

from io import BytesIO, TextIOWrapper


def show(newline: str | None) -> None:
    raw = BytesIO(b"one\r\ntwo\rthree\nfour\r")
    stream = TextIOWrapper(raw, newline=newline)
    print(repr(newline), repr(stream.readline()), repr(stream.readline()), repr(stream.read()))
    print(stream.read() == "", stream.buffer is raw)
    stream.close()
    print(raw.closed)


show(None)
show("")
show("\r")
show("\n")
show("\r\n")

for prefix in [8190, 8191, 8192]:
    name = "x" * prefix + "🌍\r\nrest"
    raw = BytesIO(name.encode())
    stream = TextIOWrapper(raw)
    print(len(stream.readline()), repr(stream.read(2)), repr(stream.read()))
    stream.close()

split = BytesIO(b"a" * 8191 + b"\r\nb\rc\n")
with TextIOWrapper(split, newline="") as stream:
    print(len(stream.readline()), repr(stream.readline()), repr(stream.readline()))
print(split.closed)
