"""Check pending exceptions and live depth across native stack segments."""
import sys


def climb(count: int) -> int:
    if count == 0:
        return 0
    return 1 + climb(count - 1)


def reenter(depth: int) -> int:
    try:
        return climb(depth)
    except RecursionError:
        # The failed attempt and all intervening calls have unwound.
        return -climb(3)


def fail_inside(n: int) -> int:
    if n:
        return fail_inside(n - 1)
    return 9 // n


def exercise() -> None:
    original = sys.getrecursionlimit()
    try:
        for limit in [32, 90, 36, 2000]:
            sys.setrecursionlimit(limit)
            print(sys.getrecursionlimit(), reenter(48), reenter(7))
            try:
                fail_inside(5)
            except ZeroDivisionError:
                print("caught", reenter(4))
            print(reenter(1500))
    finally:
        sys.setrecursionlimit(original)
    print(climb(4))


exercise()
