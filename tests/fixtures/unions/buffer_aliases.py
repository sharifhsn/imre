from io import BytesIO


def suffix(lhs: bytes | bytearray, rhs: bytes | bytearray) -> bytes | bytearray:
    lhs += rhs
    return lhs


def write(data: bytes | bytearray) -> None:
    sink = BytesIO()
    print(sink.write(data), repr(sink.getvalue()))


def extend(x: bytearray) -> None:
    original = x
    x += (x := bytearray(b"1"))
    try:
        x += x
    except BufferError as error:
        print("direct", str(error))
    x.extend(x)
    print(repr(original), repr(x))


def mutate(buffer: bytearray) -> bytes:
    buffer.extend(b"!")
    return b"?"


def observed(buffer: bytearray) -> None:
    buffer += mutate(buffer)
    print(repr(buffer))


array = bytearray(b"\xff")
write(suffix(b"\x00", array))
write(suffix(array, b"\x00"))
try:
    write(suffix(array, array))
except BufferError as error:
    print("aliased", str(error))
empty = bytearray()
write(suffix(empty, empty))
other = bytearray(b"x")
write(suffix(array, other))
print(repr(other))
print(repr(array))
extend(array)
observed(array)
print(repr(array))
