def show(parts: list[bytes]) -> None:
    print(len(parts))
    for part in parts:
        print(repr(part))


def paths() -> bytes:
    print("paths")
    return b"\0a\nb\0\0bad\xff\0"


def separator() -> bytes:
    print("separator")
    return b"\0"


def limit() -> int:
    print("limit")
    return 2


show(paths().split(maxsplit=limit(), sep=separator()))
show(paths().split(b"\0"))
show(paths().split(b"\0")[:-1])
show(b"".split(b"\0"))
show(b"abc".split(b"x"))
show(b"a\0b".split(b"\0", 0))
show(b"aaaaa".split(b"aa", -2))
show(b"\xff\0x\xff\0".split(b"\xff\0"))
show(b"".split())
show(b"\r\t ".split(maxsplit=0))
data = b"\t \xff\x1c\v\none\rtwo\f  "
show(data.split())
show(data.split(None, 0))
show(data.split(None, 1))

try:
    b"".split(b"", 0)
except ValueError as exc:
    print(str(exc))
try:
    b"abc".split(b"", 9223372036854775808)
except OverflowError as exc:
    print(str(exc))
try:
    b"ok\0bad\xff".split(b"\0")[1].decode()
except UnicodeDecodeError as exc:
    print(str(exc))

for data in [b"x-x", b"-", b"xx-xx"]:
    left, right = data.split(b"-")
    print(left is right)
