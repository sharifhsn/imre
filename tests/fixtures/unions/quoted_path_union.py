import os as paths
from pathlib import Path
from typing import Union

Source = Union[str, "paths.PathLike[str]"]


def lookup(value: Source) -> str:
    return paths.fspath(value)


print(lookup("δ/data"))
print(lookup(Path("cache") / "segments"))
