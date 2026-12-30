from io import StringIO, BytesIO
from typing import Any, BinaryIO, Callable, IO, cast


def reader(stream: IO[Any], default: bool = False) -> bool:
    try:
        return isinstance(stream.read(0), bytes)
    except Exception:
        return default


def writer(stream: IO[Any], default: bool = False) -> bool:
    try:
        stream.write(b"")
    except Exception:
        try:
            stream.write("")
            return False
        except Exception:
            pass
        return default
    return True


def check(stream: IO[Any], predicate: Callable[[IO[Any], bool], bool]) -> BinaryIO | None:
    if predicate(stream, False):
        return cast(BinaryIO, stream)
    return None


def show(source: IO[Any]) -> None:
    found = check(source, reader)
    other = check(source, writer)
    print(found is source, other is source)
    if found is not None and other is not None:
        print(found.read(1), other.write(b"!"))


data = BytesIO(b"abc")
show(data)
print(data.getvalue())
data.close()
show(data)
show(StringIO("é"))
