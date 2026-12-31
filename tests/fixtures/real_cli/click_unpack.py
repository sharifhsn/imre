from click.parser import _unpack_args
import sys


def show(args: list[str], spec: list[int]) -> None:
    try:
        values, left = _unpack_args(args, spec)
        print(values)
        print(left)
    except TypeError as error:
        print("TypeError", str(error))
    print(args, spec)


case = sys.argv[1]
if case == "empty":
    show([], [])
elif case == "missing":
    show([], [1, 2])
elif case == "extra":
    show(["left"], [])
elif case == "single":
    show(["a", "b", "c"], [1, 1])
elif case == "unicode":
    show(["α", "β", "γ", "δ"], [2, 2, 1])
elif case == "short-group":
    show(["alpha"], [2])
elif case == "wildcard-middle":
    show(["a", "b", "c", "d", "e", "f"], [1, -1, 1, 2])
elif case == "short-tail":
    show(["a", "b"], [1, -1, 2])
elif case == "wildcard-all":
    show(["a", "b", "c"], [-1])
elif case == "missing-tail":
    show([], [-1, 1])
elif case == "duplicate-wildcard":
    show(["a", "b"], [-1, -1])
elif case == "zero-width":
    show(["last"], [0, 1])
else:
    raise ValueError("invalid test case")
