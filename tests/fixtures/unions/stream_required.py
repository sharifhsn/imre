import io
from typing import IO, Any


def observe(stream: IO[Any]) -> None:
    print(getattr(stream, "encoding", None))
    try:
        print(stream.encoding)
    except AttributeError as exc:
        print(str(exc))
    try:
        print(stream.errors)
    except AttributeError as exc:
        print(str(exc))


data = io.BytesIO()
observe(data)
with open("binary.data", "wb") as out:
    observe(out)
with open("binary.data", "rb") as read:
    observe(read)
with open("binary.data", "rb", buffering=0) as raw:
    observe(raw)
data.close()
observe(data)
observe(io.StringIO())
observe(io.TextIOWrapper(io.BytesIO(), encoding="utf-8", errors="replace"))
