import atexit


def farewell() -> None:
    print("farewell")


def fail(count: int) -> int:
    return 1 // count


atexit.register(farewell)
atexit.register(farewell)
print("body")
fail(0)
