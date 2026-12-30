import io
from typing import IO, Any


def getattr(stream: IO[Any], name: str, default: None) -> str:
    return "my " + name


def lookup(stream: IO[Any], key: str) -> str | None:
    found = getattr(stream, key, None)
    return found


print(lookup(io.StringIO(), "other"))
