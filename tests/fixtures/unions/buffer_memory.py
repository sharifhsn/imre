from io import BytesIO, StringIO, TextIOWrapper
from typing import IO, BinaryIO, Any


def buffer(stream: IO[Any]) -> BinaryIO | None:
    return getattr(stream, "buffer", None)


print(buffer(BytesIO()) is None, buffer(StringIO()) is None)
data = BytesIO(b"hello")
wrapper = TextIOWrapper(data, encoding="utf-8")
first = buffer(wrapper)
second = buffer(wrapper)
if first is not None and second is not None:
    print(first is second)
    print(first.read(2))
    print(wrapper.read())
    wrapper.close()
    print(first.closed, second.closed, buffer(wrapper) is first)
