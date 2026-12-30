import io
from typing import Any, BinaryIO, cast


class Proxy:
    def __init__(self, stream: BinaryIO) -> None:
        self.data = stream

    def __getattr__(self, name: str) -> Any:
        return getattr(self.data, name)

    def isatty(self) -> bool:
        return True


class Holder:
    def __init__(self, stream: BinaryIO) -> None:
        self.proxy = stream = cast(BinaryIO, Proxy(stream))
        self.flag = stream.isatty()
        self.same = self.proxy is stream


source = io.BytesIO(b"hello")
value = Holder(source)
print(value.flag, value.same, value.proxy.read(2), source.tell())
