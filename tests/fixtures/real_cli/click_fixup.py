"""Exercise Click's actual binary stream proxy with and without forced capabilities."""

import io
import sys
from tempfile import TemporaryFile
from typing import BinaryIO

from click._compat import _FixupStream


def check(stream: BinaryIO) -> None:
    proxy = _FixupStream(stream)
    forced = _FixupStream(stream, True, True)
    print(proxy.readable(), proxy.writable(), proxy.seekable())
    print(forced.readable(), forced.writable(), forced.seekable())
    if proxy.readable():
        print(proxy.read1(2), proxy.read1(5))
    if proxy.writable():
        print(proxy.write(b"!"))
        proxy.flush()


def exercise(case: str) -> None:
    if case == "memory":
        memory = io.BytesIO(b"uvwxyz")
        check(memory)
        print(memory.getvalue())
    elif case == "read":
        with open("source.py", "rb") as source:
            check(source)
    elif case == "raw":
        with open("source.py", "rb", buffering=0) as source:
            check(source)
    elif case == "write":
        with open("source.py", "wb") as target:
            check(target)
    elif case == "update":
        with TemporaryFile() as both:
            both.write(b"abcdef")
            both.seek(0)
            check(both)
    elif case == "closed":
        closed = io.BytesIO()
        closed.close()
        forced = _FixupStream(closed, True, True)
        print(forced.readable(), forced.writable())
        try:
            print(forced.read1(2))
        except ValueError as exc:
            print(str(exc))
    else:
        raise RuntimeError("unknown stream proxy case")


exercise(sys.argv[1])
