"""Compare lazy and borrowed streams through the installed Click wheel."""

import sys
from click.utils import _KeepOpenFile, _LazyFile


def exercise(case: str) -> None:
    if case == "borrowed":
        with open("source.py") as f:
            with _KeepOpenFile(f) as borrowed:
                print(next(iter(borrowed)))
            print("open", not f.closed)
            print(f.readline())
        return
    if case == "missing":
        try:
            _LazyFile("missing.txt")
        except FileNotFoundError:
            print("missing")
        return
    if case == "binary":
        reader = _LazyFile("source.py", "rb")
    else:
        reader = _LazyFile("source.py", "r", encoding="utf-8")
    print("unopened", reader._f is None)
    it = iter(reader)
    print("opened", reader._f is not None)
    if case != "empty":
        print(next(it))
    for line in reader:
        print(line)
    reader.close()
    try:
        iter(reader)
    except ValueError as error:
        print(str(error))


exercise(sys.argv[1])
