import io
from typing import Any, BinaryIO, cast


class Proxy:
    def __init__(self, stream: BinaryIO) -> None:
        self.data = stream
        self.wide = False

    def __getattr__(self, name: str) -> Any:
        return getattr(self.data, name)

    def read1(self, size: int) -> bytes:
        print("chunk", size)
        if self.wide:
            return self.data.read(size)
        first = self.data.read(1)
        if first == b"?":
            raise ValueError("broken stream")
        if first == b"!":
            print("nested", owner[0].read(1))
        return first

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


owner: list[Text] = []


def exercise() -> None:
    text = Text(io.BytesIO(b"!abc"))
    owner.append(text)
    print("outer", text.read(2))
    print("end", text.read())

    data = io.BytesIO("é\r\n123\nz".encode())
    text = Text(data)
    print("zero", text.read(0))
    print("character", text.read(1))
    print("separator", repr(text.readline()))
    print("partial", repr(text.readline(2)))
    print("lines", text.readlines())
    print("eof", repr(text.read()))

    text = Text(io.BytesIO(b"?a?bc?d"))
    try:
        print(text.read(1))
    except ValueError as exc:
        print("first", str(exc))
    try:
        print(text.readline())
    except ValueError as exc:
        print("second", str(exc))
    print(text.read(2))
    print(text.read())

    text = Text(io.BytesIO("é".encode() * 30000))
    text.alias.wide = True
    for n in (0, 10000, 5001, 10000):
        print("result", len(text.read(n)))
    print("line", len(text.readline(9500)))


exercise()
