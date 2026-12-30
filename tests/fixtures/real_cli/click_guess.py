"""Exercise the installed Click type inference entry with real defaults."""

import sys

from click.types import INT, _guess_type


def exercise(case: str) -> None:
    if case == "none":
        print(_guess_type(None, None) is None)
    elif case == "empty-list":
        print(_guess_type(None, []) is None)
    elif case == "empty-tuple":
        print(_guess_type(None, ()) is None)
    elif case == "int":
        print(_guess_type(None, 42) is int)
    elif case == "float":
        print(_guess_type(None, 2.5) is float)
    elif case == "text":
        print(_guess_type(None, "value") is str)
    elif case == "bool":
        print(_guess_type(None, False) is bool)
    elif case == "bytes":
        print(_guess_type(None, b"data") is bytes)
    elif case == "sequence":
        print(_guess_type(None, [3, 4]) is int)
    elif case == "pairs":
        pair = _guess_type(None, [(1, "x"), (2, "y")])
        if isinstance(pair, tuple):
            print(pair)
    elif case == "groups":
        group = _guess_type(None, [[1, 2], [3]])
        if isinstance(group, tuple):
            print(group)
    elif case == "override":
        print(_guess_type(str, 5) is str)
    elif case == "parameter":
        print(_guess_type(INT, "x") is INT)
    else:
        raise RuntimeError("unknown case")


exercise(sys.argv[1])
