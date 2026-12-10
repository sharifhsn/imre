# A test that leaves the function filters the members for what follows it.
def size(value: int | str | bytes | None) -> int:
    if value is None:
        return -1
    if isinstance(value, int):
        return value
    # str or bytes: both have a length, and the word answers without a switch.
    return len(value)


def first(value: str | bytes | bytearray) -> str:
    if isinstance(value, str):
        return value[:1]
    if not value:
        raise ValueError("empty buffer")
    # bytes or bytearray: the conversion selects on the member.
    return chr(bytes(value)[0])


def head(value: int | str | bytes) -> str:
    if isinstance(value, int):
        return "int"
    # A str gives a str and bytes give an int: the item is a word again.
    item = value[0]
    return f"item {item}"


print(size(None), size(12), size("four"), size(b"bytes"))
print(first("text"), first(b"bytes"), first(bytearray(b"buffer")))
print(head(3), head("text"), head(b"bytes"))
try:
    first(b"")
except ValueError as error:
    print("refused:", error)
