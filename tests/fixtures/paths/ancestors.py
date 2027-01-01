"""Iterating an ancestor view is a lexical operation for every flavor."""

from pathlib import Path, PurePosixPath, PureWindowsPath


def fresh() -> Path:
    print("source")
    return Path("/proj/../nested/item")


def parents(path: Path) -> list[Path]:
    return list(path.parents)


def run() -> None:
    for path in [Path("a/b/c"), Path(".."), Path("."), Path("/"), Path("//a/b")]:
        print([str(p) for p in parents(path)])
    for p in (Path("here"), *fresh().parents):
        print(str(p))
    for posix in PurePosixPath("/one/../two").parents:
        print(str(posix))
    for win in PureWindowsPath("C:/one/two/three").parents:
        print(str(win))
    for unc in PureWindowsPath("//server/share/a/b").parents:
        print(str(unc))


run()
