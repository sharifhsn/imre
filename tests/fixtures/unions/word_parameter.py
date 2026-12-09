def size(label: str | bytes | bytearray) -> int:
    if isinstance(label, (bytes, bytearray)):
        return len(label) + 100
    return len(label)


def describe(value: int | str | bytes) -> str:
    if isinstance(value, str):
        return "str:" + value.upper()
    if isinstance(value, bytes):
        return "bytes:" + value.decode("ascii")
    return "int"


def text(label: str | bytes | bytearray) -> str:
    if isinstance(label, bytes):
        return label.decode("ascii")
    if isinstance(label, str):
        return label
    return "?"


def first(value: str | bytes | bytearray, fallback: int | str | None = None) -> str:
    if isinstance(value, str):
        return value[:1]
    return str(fallback)


def total(labels: list[str], extra: str | bytes | bytearray) -> int:
    count = size(extra)
    for label in labels:
        count += size(label)
    return count


print(size("abc"), size(b"abcd"))
print(describe("a"), describe(b"zz"), describe(1))
print(text("x"), text(b"y"))
print(first("hello"), first(b"x"), first(b"x", 4), first(b"x", "f"))
print(total(["a", "bc"], b"def"), total([], "x"))
