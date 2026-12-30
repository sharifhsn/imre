"""Compare the installed Click file opener on real paths and descriptors."""

import os
import sys
from pathlib import Path

from click._compat import _wrap_io_open


def read(
    file: str | os.PathLike[str] | int,
    mode: str,
    encoding: str | None,
    errors: str | None,
) -> None:
    with _wrap_io_open(file, mode, encoding, errors) as f:
        print(f.readable(), f.writable(), f.seekable(), f.isatty())
        print(repr(f.read(2)), repr(f.readline()), repr(f.read()))
    print(f.closed)


def exercise(case: str) -> None:
    if case == "text":
        read("source.py", "r", None, None)
    elif case == "replace":
        read(Path("source.py"), "tr", "utf-8", "replace")
    elif case == "latin1":
        read("source.py", "rt", "latin1", "strict")
    elif case == "binary":
        # Click deliberately ignores text parameters in this branch.
        read(Path("source.py"), "br", "bad-encoding", "bad-policy")
    elif case == "fd":
        fd = os.open("source.py", os.O_RDONLY)
        read(fd, "rb", "utf8", "strict")
        try:
            os.close(fd)
        except OSError as error:
            print(error.errno)
    elif case == "fd-write":
        fd = os.open("source.py", os.O_RDWR)
        with _wrap_io_open(fd, "w", "utf-8", None) as stream:
            print(stream.fileno() == fd, stream.write("é"))
    elif case == "fd-append":
        fd = os.open("source.py", os.O_RDWR)
        with _wrap_io_open(fd, "a+b", None, "strict") as stream:
            print(stream.fileno() == fd, repr(stream.read()), stream.write(b"+"))
    elif case == "update":
        read("source.py", "r+b", None, None)
    elif case == "text-update":
        read("source.py", "r+t", None, None)
    elif case == "write" or case == "append" or case == "create":
        mode = "wt" if case == "write" else "at" if case == "append" else "x"
        with _wrap_io_open(Path("source.py"), mode, "utf8", None) as stream:
            print(stream.readable(), stream.writable(), stream.write("éλ\n"))
            stream.flush()
    elif case == "write-binary":
        with _wrap_io_open("source.py", "wb", "fake", "strict") as stream:
            print(stream.write(b"\xff\x00\n"))
    elif case == "missing":
        read("source.py", "r", None, None)
    elif case == "exclusive":
        read("source.py", "xb", None, None)
    elif case == "negative":
        read(-1, "r", None, None)
    elif case == "codec":
        with _wrap_io_open("source.py", "w", "bad-codec", None) as stream:
            print("unexpected")
    else:
        read("source.py", case, None, "strict")


try:
    exercise(sys.argv[1])
except ValueError as error:
    print("ValueError", str(error))
except OSError as error:
    print("OSError", error.errno, str(error))
except LookupError as error:
    print("LookupError", str(error))
