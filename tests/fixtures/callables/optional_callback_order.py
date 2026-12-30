from typing import Callable


def add(left: int, right: int) -> int:
    print("called")
    return left + right


def choose(ok: bool) -> Callable[[int, int], int] | None:
    print("choose", ok)
    if ok:
        return add
    return None


def arg(i: int) -> int:
    print("arg", i)
    if i == 0:
        raise ValueError("argument")
    return i


def run(ok: bool, n: int) -> None:
    try:
        print(choose(ok)(arg(2), arg(n)))
    except TypeError as err:
        print(str(err))
    except ValueError as err:
        print(str(err))


run(False, 1)
run(True, 3)
run(False, 0)
run(True, 0)
