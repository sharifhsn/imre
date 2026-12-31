"""The wrapper owns the same binary descriptor seen by the caller."""

import io


def make_file(path: str) -> None:
    output = open(path, "wb")
    view = io.TextIOWrapper(output, encoding="latin-1", newline="\r\n")
    print(view.readable(), view.writable(), view.seekable())
    print(view.fileno() == output.fileno(), view.buffer is output)
    print(view.write("café\n"))
    view.flush()
    print(output.tell())
    detached = view.detach()
    print(detached is output, detached.closed)
    detached.write(b"last")
    detached.close()
    print(output.closed)


def inspect_file(path: str) -> None:
    raw = open(path, "rb")
    wrapped = io.TextIOWrapper(raw, encoding="latin-1")
    print(wrapped.readable(), wrapped.writable(), wrapped.seekable())
    print(wrapped.fileno() == raw.fileno(), wrapped.buffer is raw)
    print(repr(wrapped.readline()), repr(wrapped.read()))
    wrapped.close()
    print(wrapped.closed, raw.closed)


def create_view(buffer: io.BytesIO) -> None:
    text = io.TextIOWrapper(buffer)
    text.write("closed at return")


make_file("wrapped.txt")
inspect_file("wrapped.txt")
memory = io.BytesIO()
create_view(memory)
print(memory.closed)
