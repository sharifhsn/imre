import io
import typing as t


def is_binary(stream: t.IO[t.Any], default: bool = False) -> bool:
    try:
        return isinstance(stream.read(0), bytes)
    except Exception:
        return default


def text(stream: t.IO[t.Any]) -> None:
    print(is_binary(stream), is_binary(stream, True))
    first = stream.read(2)
    if isinstance(first, bytes):
        print(first)
    else:
        print(first)
    second = stream.readline()
    if isinstance(second, bytes):
        print(second)
    else:
        print(second)
    print(isinstance(stream.read(-1), bytes))
    stream.close()
    print(is_binary(stream), is_binary(stream, True))


text(io.StringIO("é猫y\nlast"))
text(io.BytesIO(b"abx\nlast"))
text(io.TextIOWrapper(io.BytesIO("é猫z\nlast".encode()), encoding="utf-8"))
