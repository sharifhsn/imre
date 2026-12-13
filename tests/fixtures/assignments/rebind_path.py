from pathlib import Path


def parts(path: Path) -> list[str]:
    return [path.name, path.stem]


def main() -> None:
    path = Path("abc.txt")
    original = path
    path = parts(path)
    path.append("extra")
    print(original.name, path)


main()


def handler_local(fail: bool) -> None:
    try:
        if fail:
            raise ValueError("caught")
    except ValueError as item:
        print(item)
    for item in [("one", 1), ("two", 2)]:
        print(item)


handler_local(True)
handler_local(False)
