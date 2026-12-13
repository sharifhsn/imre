import sys


def stop(message):
    sys.exit(message)


def last(records):
    try:
        offset = int("7")
    except Exception:
        stop("bad offset")

    index = None
    for index, record in enumerate(records):
        if record == "end":
            break

    if index is None:
        return -1
    return index + offset


print(last(["a", "end", "b"]))
print(last(["a", "b", "c"]))
empty: list[str] = []
print(last(empty))
