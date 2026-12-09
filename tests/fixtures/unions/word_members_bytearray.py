"""A bytearray among the members of a union: comparison, concatenation, the
methods that read it or return a changed copy, membership, its text, and a
loop over a value that is bytes or a bytearray."""


def b(left: str | bytes | bytearray, right: bytes) -> bool:
    return left == right


def c(left: int | str | bytes, right: bytes) -> bool:
    return left != right


def same(left: str | bytes | bytearray, right: bytearray) -> bool:
    return left == right


def differ(left: str | bytes | bytearray) -> bool:
    return left != bytearray(b"ab")


def eq2(left: bytearray, right: bytes) -> bool:
    return left == right and right == left and left == left


def order(left: bytearray, right: bytes) -> bool:
    return left < right or right >= left


def join(left: bytearray, right: bytes) -> None:
    print(left + right, right + left, left + left, type(right + left).__name__)
    print(left.upper(), left.lower(), left.startswith(b" a"), left.hex())
    print(b"b" in left, left in right, 97 in left, b"zz" not in left)
    print(str(left), repr(left), f"{left}", f"{left!r}", left)
    print("v", left, 1)


print(b("ab", b"ab"), b(b"ab", b"ab"), b(bytearray(b"ab"), b"ab"), c(1, b"a"), c(b"a", b"a"))
print(same("ab", bytearray(b"ab")), same(b"ab", bytearray(b"ab")), same(bytearray(b"ab"), bytearray(b"ab")))
print(differ("ab"), differ(b"ab"), differ(bytearray(b"ab")), eq2(bytearray(b"k"), b"k"))
print(order(bytearray(b"a"), b"b"), order(bytearray(b"c"), b"b"))
join(bytearray(b" ab'"), b"cd")


def total(data: bytes | bytearray) -> int:
    count = 0
    for byte in data:
        count += byte
    return count


def grow(data: bytearray) -> int:
    # The loop reads the bytearray as it is at each step.
    steps = 0
    for byte in data:
        steps += 1
        if byte == 97 and len(data) < 5:
            data.append(98)
    return steps


def show(value: int | str | bytes | bytearray) -> None:
    print(value)
    print("v", value)
    text = str(value)
    print(text, repr(value), f"{value}", f"{value!r}")


print(total(b"ab"), total(bytearray(b"ab")), grow(bytearray(b"aaa")))
show(3)
show("s")
show(b"by")
show(bytearray(b"ba"))
