"""Expand only the leading component and consult the live HOME at each call."""

import os
from pathlib import Path


def show(path: Path) -> None:
    try:
        print(path.expanduser())
    except RuntimeError as exc:
        print(str(exc))


def run() -> None:
    os.environ["HOME"] = "/tmp/a/./b//"
    show(Path("~"))
    show(Path("./~") / "cache" / ".." / "data")
    show(Path("x/~/y"))
    show(Path("/~/dir"))
    show(Path("~missing_account_for_imre_test_00000000000000000000000/docs"))
    os.environ["HOME"] = "~other"
    show(Path("~/docs"))
    os.environ["HOME"] = ""
    show(Path("~/docs"))
    os.environ["HOME"] = "//share/dir/"
    print(Path("~/docs").expanduser())
    os.environ["HOME"] = "."
    show(Path("~/docs"))
    show(Path("."))


run()
