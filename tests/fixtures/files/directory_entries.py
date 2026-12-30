import errno
import os
from pathlib import Path


def default() -> int:
    print("default evaluated")
    return 31


def main() -> None:
    print(
        getattr(os, "O_RDWR", default()) == os.O_RDWR,
        getattr(os, "O_BINARY", default()),
    )
    with open("one", "wb") as fp:
        fp.write(b"source")
    with open("two", "wb") as fp:
        fp.write(b"old")
    directory = os.open(".", os.O_RDONLY)
    try:
        os.chmod(b"one", 0o600, dir_fd=directory)
        print(os.stat("one").st_mode & 0o777)
        print(
            os.access("one", os.R_OK, dir_fd=directory), os.access(b"absent", os.F_OK)
        )
        os.rename(b"one", "interim", src_dir_fd=directory, dst_dir_fd=directory)
        os.replace(Path("interim"), "two", dst_dir_fd=directory)
        print(os.path.exists("one"), os.path.isfile(b"two"), os.path.isdir(directory))
        print(os.path.exists(directory), os.path.isfile(directory), os.path.isdir(b"."))
        print(os.stat("two").st_mode & 0o777)
        try:
            os.replace(b"absent", "two")
        except OSError as e:
            print(e.errno == errno.ENOENT, str(e))
            print(e.filename == b"absent", e.filename2 == "two")
            print(os.path.isdir(e.filename), os.access(e.filename, os.W_OK))
        with open("two", "rb") as inp:
            print(repr(inp.read()))
    finally:
        os.close(directory)
    print(os.path.exists(directory), os.path.isdir(directory))


main()
