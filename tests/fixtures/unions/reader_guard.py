from io import BytesIO, StringIO
from typing import IO, Any, BinaryIO, TextIO, cast


def probe(file: IO[Any], on_error: bool = False) -> bool:
    try:
        return isinstance(file.read(0), bytes)
    except Exception:
        return on_error


def get(file: IO[Any]) -> BinaryIO | None:
    if probe(file, on_error=False):
        return cast(BinaryIO, file)
    return None


def other(file: IO[Any]) -> TextIO | None:
    if not probe(file=file, on_error=True):
        return file
    return None


def demo(file: IO[Any]) -> None:
    source = get(file)
    if source is not None:
        print(source.read(1))
    text = other(file)
    if text is not None:
        print(text.read(1))
    file.close()
    print(get(file) is None, other(file) is None)


demo(BytesIO(b"abc"))
demo(StringIO("猫"))
