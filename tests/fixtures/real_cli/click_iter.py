from click.core import _check_iter

import sys
from io import BytesIO, StringIO
from typing import Any


def consume(value: Any) -> None:
    try:
        iterator = _check_iter(value)
    except (TypeError, ValueError) as exc:
        print(isinstance(exc, TypeError), str(exc))
        return
    print("acquired")
    for item in iterator:
        print(repr(item))


def exercise(case: str) -> None:
    if case == "none":
        consume(None)
    elif case == "scalar":
        consume(9)
    elif case == "string":
        consume("café")
    elif case == "empty":
        empty: list[str] = []
        consume(empty)
    elif case == "numbers":
        consume([1, -3, 2**80])
    elif case == "tuple":
        consume(("abc", None, False, 2, 1.5, b"xyz"))
    elif case == "bytes":
        consume(b"a\x00\xff")
    elif case == "mapping":
        consume({"first": "x", "last": "y"})
    elif case == "text-stream":
        consume(StringIO("one\n猫\nthree"))
    elif case == "binary-stream":
        consume(BytesIO(b"one\n\xff"))
    elif case == "closed":
        stream = StringIO()
        stream.close()
        consume(stream)
    else:
        raise RuntimeError("unknown iteration case")


exercise(sys.argv[1])
