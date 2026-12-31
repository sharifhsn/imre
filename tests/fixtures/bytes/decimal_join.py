from typing import Callable


def format_with(str: Callable[[int], str], data: bytes):
    values = list(data)
    print("-".join(str(n) for n in values), "-".join(map(str, values)))
    return "-".join(str(n) for n in data)


def square(n: int) -> str:
    print(n)
    return str(n * n)


print(format_with(square, b"\x09\x00\x63"))


def separator(data):
    data.append(99)
    return "🌻"


data = bytearray(b"\x00\x80\xff")
print(separator(data).join(str(n) for n in data[::-1]))
print(" ".join(str(n) for n in b""))
print(" ".join(str(n) for n in b"a"))
print("".join(str(n) for n in b"\x00\x09\x0a\x63\x64\xff"))
try:
    print(",".join(str(n) for n in data[::0]))
except ValueError as error:
    print(error)


def sliced(data: bytes, start: int | None, stop: int | None):
    print("界".join(str(n) for n in data[start:stop:1]))


huge = 1 << 100
sliced(b"abc", -huge, huge)
sliced(b"abc", 2, 1)
sliced(b"abc", -2, None)
sliced(b"", None, -1)


def start(items: list[bytearray]) -> int:
    items[0].append(20)
    items[0] = bytearray(b"new")
    return 1


def stop(items: list[bytearray]) -> int:
    print(items[0][2])
    return 100


# Keep the original bytearray alive and observe its length after both bounds.
items = [bytearray(b"\x01\x02")]
print(separator(items[0]).join(str(n) for n in items[0][start(items):stop(items)]))
