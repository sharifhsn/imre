def compare(text: str, part: str, start: int | None, end: int | None) -> None:
    print(text.find(part, start, end), text.rfind(part, start, end))
    print(text.count(part, start, end), text.startswith(part, start, end), text.endswith(part, start, end))
    try:
        print(text.index(part, start, end), text.rindex(part, start, end))
    except ValueError as error:
        print(str(error))


def raw(data: bytes, part: bytes, start: int | None, end: int | None) -> None:
    print(data.find(part, start, end), data.rfind(part, start, end), data.count(part, start, end))
    print(data.startswith(part, start, end), data.endswith(part, start, end))
    try:
        print(data.index(part, start, end), data.rindex(part, start, end))
    except ValueError as error:
        print(str(error))


for i in [-(1 << 100), -5, -1, 0, 1, 4, 5, 1 << 100]:
    for j in [-5, -1, 0, 2, 4, 1 << 100]:
        compare("é🍑\x00é", "é", i, j)
        compare("é🍑\x00é", "", i, j)
        raw(b"\xff\x00a\xff", b"\xff", i, j)
        raw(b"\xff\x00a\xff", b"", i, j)

compare("", "", None, None)
compare("aaabaa", "aa", None, -1)
raw(b"", b"", None, None)
raw(b"aaabaa", b"aa", 1, None)
print(b"aaabaa".find(b"aa", True, None), "aaabaa".count("aa", False, True))
print("üüü".count("üü"), "μμνμ".rfind("μ"), "apple".rindex("p", 2))
print(b"ababa".count(b"aba"), b"ababa".rfind(b"aba"))
print(b"\x00\x01".index(False), b"\x01".count(True))
for n in [-1, 0, 255, 256, 1 << 100]:
    try:
        payload = b"\xff\x00\xff"
        print(payload.find(n), payload.rfind(n), payload.count(n, 1))
        print(payload.index(n, None, 2), payload.rindex(n))
    except ValueError as error:
        print(str(error))


def bound(n: int) -> int | None:
    print(n)
    if n == 2:
        return None
    return n


print("🍑x".find("x", bound(1), bound(2)))
print(b"abca".endswith(b"a", bound(0), bound(2)))
