"""Exercise the real Click open_stream factory and its atomic close path."""

import os
import sys
from pathlib import Path

from click._compat import open_stream


def read(path: str | os.PathLike[str], mode: str, atomic: bool) -> None:
    stream, close = open_stream(
        path, mode, encoding="utf-8", errors="replace", atomic=atomic
    )
    print(close, stream.readable(), stream.writable(), stream.isatty())
    print(repr(stream.read(2)), repr(stream.read()))
    if close:
        stream.close()
    print(stream.closed)


def write(path: str | os.PathLike[str], mode: str, atomic: bool) -> None:
    stream, close = open_stream(path, mode, encoding="utf-8", atomic=atomic)
    if "b" in mode:
        count = stream.write(b"new\x00\xff\n")
    else:
        count = stream.write("éλ\n")
    stream.flush()
    print(close, count, stream.closed)
    if close:
        if os.path.exists("source.py"):
            with open("source.py", "rb") as before:
                print("before close", repr(before.read()))
        else:
            print("missing before close")
        stream.close()
        stream.close()
    print(stream.closed)


def exercise(case: str) -> None:
    if case == "stdin":
        read(Path("-"), "r", True)
    elif case == "binary-stdin":
        read("-", "rb", False)
    elif case == "stdout":
        write(Path("-"), "w", False)
    elif case == "binary-stdout":
        write("-", "wb", True)
    elif case == "stdout-codec":
        stream, close = open_stream("-", "w", encoding="latin1")
        stream.write("résumé\n")
        stream.flush()
        print(close, stream.closed)
    elif case == "read" or case == "missing":
        read("source.py", "rt", False)
    elif case == "read-binary":
        read(Path("source.py"), "rb", False)
    elif case == "direct":
        write("source.py", "w", False)
    elif case == "append":
        write(Path("source.py"), "ab", False)
    elif case == "exclusive":
        write("source.py", "x", False)
    elif case == "atomic-new" or case == "atomic-replace":
        write(Path("source.py"), "wt", True)
    elif case == "atomic-binary":
        write("source.py", "wb", True)
    elif case == "atomic-update":
        write("source.py", "w+b", True)
    elif case == "atomic-read":
        read("source.py", "r", True)
    elif case == "atomic-append":
        write("source.py", "a", True)
    elif case == "atomic-exclusive":
        write("source.py", "x", True)


try:
    exercise(sys.argv[1])
except OSError as error:
    print(error.errno, str(error))
except ValueError as error:
    print(str(error))
