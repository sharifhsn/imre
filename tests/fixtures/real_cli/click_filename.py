"""Drive the pinned Click filename display logic through normal imports."""

import sys
from pathlib import Path

from click.utils import format_filename


def exercise(case: str) -> None:
    if case == "text":
        print(format_filename("é/東京/💡.py"))
    elif case == "short":
        print(format_filename("//dir//猫.py", shorten=True))
    elif case == "trailing":
        print(repr(format_filename("/root/folder/", True)))
    elif case == "bytes":
        print(format_filename(b"src/\xe2\x82\xac.py"))
    elif case == "short-bytes":
        print(format_filename(b"\xffbad/\x80tail", True))
    elif case == "invalid":
        print(format_filename(b"\xc0\x80\xf0\x9f/x\xed\xa0\x80"))
    elif case == "path":
        print(format_filename(Path("a///b/./")))
    elif case == "short-path":
        print(format_filename(Path("d/é.txt"), True))
    elif case == "nul":
        print(repr(format_filename(b"a/\x00b", True)))
    elif case == "empty":
        print(repr(format_filename(b"")), repr(format_filename("", True)))
    else:
        raise RuntimeError("unknown filename case")


exercise(sys.argv[1])
