# An assignment replaces the members with the type of the value, and after an
# `if` the word can hold what it could on either path.
def text(value: str | bytes | bytearray) -> str:
    if isinstance(value, bytes):
        value = value.decode("ascii")
    elif isinstance(value, bytearray):
        value = bytes(value).decode("ascii")
    return value.title()


def widen(value: int | str | bytes, shout: bool) -> str:
    if isinstance(value, int):
        value = str(value)
    if shout and isinstance(value, str):
        value = value.encode("ascii")
    # `value` is str or bytes here: the two paths rejoin.
    if isinstance(value, bytes):
        return "bytes " + value.decode("ascii")
    return "str " + value


def count(value: int | str | None) -> int:
    total = 0
    for _ in range(2):
        if value is None:
            value = 1
        elif isinstance(value, str):
            value = len(value)
        total += value
    return total


print(text("one two"), text(b"three four"), text(bytearray(b"five six")))
print(widen(7, False), widen(7, True), widen("s", False), widen("s", True), widen(b"b", True))
print(count(None), count("four"), count(5))
