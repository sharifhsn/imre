import os
from pathlib import Path


def check(name: str | bytes | Path | int | None) -> None:
    try:
        print(os.path.isdir(name), os.path.isfile(name), os.path.exists(name))
    except (TypeError, ValueError, OverflowError) as err:
        print(str(err))
    try:
        print(os.access(name, os.R_OK))
    except (TypeError, ValueError, OverflowError) as err:
        print(str(err))


check(None)
check(-1)
check("absent")
check(b"a\x00b")
check(Path("."))
check(1 << 64)
