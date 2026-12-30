from io import BytesIO, StringIO
from typing import Any, IO


def receiver(stream: IO[Any]) -> IO[Any]:
    print("receiver")
    return stream


def data(fail: bool) -> bytes:
    print("argument")
    if fail:
        raise ValueError("argument error")
    return b"hello"


def test(stream: IO[Any], fail: bool) -> None:
    try:
        print(receiver(stream).write(data(fail)))
    except TypeError as err:
        print(str(err))
    except ValueError as exc:
        print(str(exc))


buf = BytesIO()
text = StringIO()
test(buf, True)
test(text, True)
test(buf, False)
test(text, False)
print(buf.getvalue())
print(text.getvalue())
