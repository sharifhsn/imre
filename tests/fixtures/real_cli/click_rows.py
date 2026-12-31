"""Compare Click's lazy table padding with the installed formatter."""

import sys

from click.formatting import iter_rows


def exercise(case: str) -> None:
    first = ("--version", "Print version")
    rows = [first, ("-h", "Help"), ("", "")]
    if case == "empty":
        print(list(iter_rows([], 4)))
    elif case == "unchanged":
        print(list(iter_rows(rows, 2)))
    elif case == "negative":
        print(list(iter_rows(rows, -1)))
    elif case == "padding":
        print(list(iter_rows(rows, 5)))
    elif case == "many":
        print(list(iter_rows(rows, 270)))
    elif case == "unicode":
        print(list(iter_rows([("猫", "clé"), ("🌊", "\n")], 3)))
    elif case == "lazy":
        pending = iter_rows(rows, 1 << 100)
        print("created")
        try:
            print(next(pending))
        except OverflowError as exc:
            print(str(exc))
    elif case == "huge":
        try:
            print(list(iter_rows(rows, 1 << 100)))
        except OverflowError as exc:
            print(str(exc))
    elif case == "negative-huge":
        try:
            print(list(iter_rows(rows, -(1 << 100))))
        except OverflowError as exc:
            print(str(exc))
    elif case == "limit":
        try:
            print(list(iter_rows(rows, sys.maxsize)))
        except MemoryError:
            print("memory")
    elif case == "identity":
        print(next(iter_rows(rows, 1)) is first)
        print(next(iter_rows(rows, 3)) is first)
    else:
        raise RuntimeError("unknown row case")


exercise(sys.argv[1])
