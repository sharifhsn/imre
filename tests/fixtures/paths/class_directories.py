"""Class directory constructors read the live process state."""

import os
import pathlib
from pathlib import Path as Location


def run() -> None:
    print(Location.cwd() == Location(os.getcwd()))
    print(pathlib.Path.cwd().is_absolute())
    print(Location.home() == Location(os.path.expanduser("~")))
    os.environ["HOME"] = "/tmp/a//b/"
    print(pathlib.Path.home())
    os.environ["HOME"] = "~"
    try:
        print(Location.home())
    except RuntimeError as exc:
        print(str(exc))


run()
