from collections.abc import Callable, Mapping
from typing import BinaryIO, TextIO
from io import BytesIO
import sys


def binary() -> BinaryIO:
    return BytesIO(b"payload")


def text(encoding: str | None = None, errors: str | None = None) -> TextIO:
    stream = sys.stdout
    if stream is None:
        raise ValueError("missing")
    return stream


binary_streams: Mapping[str, Callable[[], BinaryIO]] = {"stdout": binary}
text_streams: Mapping[str, Callable[[str | None, str | None], TextIO]] = {"stdout": text}
print(text_streams["stdout"](None, None) is sys.stdout)
print(binary_streams["stdout"]().read())
