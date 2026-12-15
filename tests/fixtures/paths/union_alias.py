import typing as T
from pathlib import Path

TextPath = T.Union[Path, str]


def names(folder: TextPath, entries: T.List[str]) -> None:
    if not folder:
        print("empty")
        return
    original = folder
    folder = Path(folder)
    for name in entries:
        print(str(folder / name))
    folder = "done"
    print(folder.upper(), str(Path(original)))


names("docs", ["a", "b"])
names(Path(), ["日"])
names("", ["a"])
