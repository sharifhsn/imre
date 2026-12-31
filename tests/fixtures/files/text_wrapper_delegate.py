"""Resolve missing stream attributes through one initialized field."""

import io
from typing import Any, BinaryIO, cast


class Stream:
    def __init__(self, stream: BinaryIO, forced: bool = False):
        self.enabled = forced
        self._stream = stream

    def __getattr__(self, name: str) -> Any:
        return getattr(self._stream, name)

    def isatty(self) -> bool:
        return self.enabled


class Outer:
    def __init__(self, text: io.TextIOWrapper):
        self.target = text
        self.encoding = "custom"

    def __getattr__(self, name: str) -> Any:
        return getattr(self.target, name)


data = io.BytesIO(b"one\ntwo\n")
view = Stream(data, True)
print(view.isatty(), view._stream.isatty(), view.closed)
print(view.read(1), view.readline(), view.tell(), view.read())
print(view.seek(2), view.read(1), data.tell())
print(cast(BinaryIO, view) is view)
other = io.BytesIO(b"replacement")
view._stream = other
print(view.read(), data.tell())
view.close()
print(view.closed, data.closed)
data.close()

raw = io.BytesIO()
wrapped = io.TextIOWrapper(raw, "ascii", "replace")
outer = Outer(wrapped)
print(outer.encoding, outer.errors, outer.buffer is raw)
print(outer.write("€"))
outer.flush()
print(raw.getvalue(), outer.detach() is raw)
print(outer.buffer is None, raw.closed)
raw.close()
