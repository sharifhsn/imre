import io
from typing import Any, IO


def receiver(stream: IO[Any]) -> IO[Any]:
    print("receiver")
    return stream


def count() -> int:
    print("size")
    return 1


def read(stream: IO[Any]) -> None:
    item = receiver(stream).read(count())
    print(isinstance(item, bytes))
    print(isinstance(receiver(stream).read(count()), bytes))


read(io.StringIO("hi"))
read(io.BytesIO(b"hi"))
