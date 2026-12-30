"""Descriptor ownership, failed setup and errors from update streams."""

import os
from pathlib import Path


def demo() -> None:
    fd = os.open("foo", os.O_RDWR | os.O_TRUNC | os.O_CREAT, 0o600)
    print(os.write(fd, b"abc"))
    f = open(fd, "wb", closefd=False)
    print(f.fileno() == fd, f.write(b"def"))
    f.close()
    print(os.lseek(fd, 0, os.SEEK_SET), os.read(fd, 6))
    g = open(fd, "a+")
    print(g.writable(), g.readable(), g.fileno() == fd, g.write("é"))
    g.close()
    try:
        os.close(fd)
    except OSError as e:
        print(str(e))


demo()


def invalid(fd: int) -> None:
    try:
        open(fd, "rb")
    except ValueError as error:
        print(str(error))
    except TypeError as error:
        print(str(error))
    except OSError as error:
        print(error.errno, error.filename == fd)


invalid(-1)
invalid(2**31)
invalid(2**80)
directory = os.open(".", os.O_RDONLY)
invalid(directory)
os.close(directory)
invalid(directory)

reader, writer = os.pipe()
try:
    open(reader, "r+b")
except OSError as error:
    print(str(error))
try:
    os.close(reader)
except OSError as error:
    print(error.errno)
os.close(writer)


def failing_wrapper(close: bool) -> None:
    fd = os.open("foo", os.O_RDONLY)
    try:
        open(fd, "rt", encoding="bad-codec", closefd=close)
    except LookupError as error:
        print(str(error))
    try:
        os.close(fd)
        print("live")
    except OSError as error:
        print(error.errno)


failing_wrapper(False)
failing_wrapper(True)


def name(value: int | str | bytes | Path | None) -> int | str | bytes | Path | None:
    print("left")
    return value


def mark() -> int:
    print("right")
    return 2**80


def compare(value: int | str | bytes | Path | None) -> None:
    print(name(value) == mark(), mark() != name(value))
    print("file" == value, value != b"file", Path("file") == value)


compare(None)
compare(2**80)
compare("file")
compare(b"file")
compare(Path("file"))
