from io import StringIO, BytesIO, TextIOWrapper
from typing import IO, Any, Literal


def observe() -> None:
    print("default")


def show(stream: IO[Any]) -> None:
    print(getattr(stream, "encoding", observe()))
    print(getattr(stream, "errors", None))


def select(stream: IO[Any], attr: Literal["errors", "encoding"]) -> str | None:
    return getattr(stream, attr, None)


show(StringIO())
show(BytesIO())
wrapper = TextIOWrapper(BytesIO(), encoding="utf-8", errors="replace")
show(wrapper)
print(select(wrapper, "errors"), select(wrapper, "encoding"))
wrapper.close()
show(wrapper)
