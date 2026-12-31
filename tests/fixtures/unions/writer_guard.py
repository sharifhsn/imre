import io
from typing import BinaryIO, IO, Any


def accepts(stream: IO[Any]) -> bool:
    try:
        stream.write(b"x")
    except Exception:
        return False
    return True


def output(stream: IO[Any]) -> BinaryIO | None:
    if accepts(stream):
        return stream
    return None


buf = io.BytesIO()
raw = output(buf)
if raw is not None:
    print(raw.write(b"two"))
print(buf.getvalue(), output(io.StringIO()) is None)
buf.close()
print(output(buf) is None)
