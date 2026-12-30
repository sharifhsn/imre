import io
from typing import IO, Any


def lookup(stream: IO[Any], key: str) -> str | None:
    found = getattr(stream, key, None)
    return found


def observe(s: IO[Any]) -> None:
    print(lookup(s, "encoding"), lookup(key="errors", stream=s))


observe(io.StringIO())
observe(io.BytesIO())
wrapper = io.TextIOWrapper(io.BytesIO(), encoding="utf-8", errors="replace")
observe(wrapper)
wrapper.close()
observe(wrapper)
