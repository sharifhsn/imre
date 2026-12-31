import os
from os import PathLike
from pathlib import Path


class Label:
    def __init__(self, name: str) -> None:
        self.name = name

    def __fspath__(self) -> str:
        print("text requested", self.name)
        return self.name


def route(value: int | PathLike[str] | str) -> None:
    if isinstance(value, int):
        print(value)
        return
    print(isinstance(value, os.PathLike), os.fspath(value))


def wider(value: PathLike[bytes] | PathLike[str] | bytes | str) -> None:
    print(os.fsdecode(value))


route(Label("custom"))
route(0)
route(Path("dir"))
route("value")
wider(b"more")
wider(Label("more"))
