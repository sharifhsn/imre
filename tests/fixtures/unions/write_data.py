from io import BytesIO, StringIO, TextIOWrapper
from typing import Any, IO


def put(stream: IO[Any], item: str | bytes) -> None:
    try:
        print("wrote", stream.write(item))
    except TypeError as err:
        print("type", str(err))
    except ValueError as err:
        print("closed", str(err))
    except OSError as err:
        print("OS", str(err))


def both(stream: IO[Any]) -> None:
    put(stream, "café🐈")
    put(stream, b"abc")
    stream.close()
    put(stream, "")
    put(stream, b"")


both(StringIO())
both(BytesIO())
both(TextIOWrapper(BytesIO(), encoding="utf-8"))
with open("text", "w", encoding="utf-8") as text:
    both(text)
with open("raw", "wb") as raw:
    both(raw)
with open("text", "r", encoding="utf-8") as input_text:
    both(input_text)
with open("raw", "rb") as input_raw:
    both(input_raw)
