import io
from typing import IO, Any


def read(stream: IO[Any]) -> None:
    try:
        print(isinstance(stream.read(1 << 80), bytes))
    except OverflowError as error:
        print(str(error))


read(io.BytesIO())
read(io.StringIO())
with open("sample", "w") as output:
    read(output)
