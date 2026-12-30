from typing import Any
from io import BytesIO, StringIO


def consume(stream: Any) -> None:
    try:
        it = iter(stream)
        for item in it:
            print(repr(item))
    except ValueError as exc:
        print(str(exc))


s = StringIO("hello\n猫\n!")
consume(s)
consume(s)
s.close()
consume(s)
b = BytesIO(b"hi\n\xff\n!")
consume(b)
b.close()
consume(b)
