MARKS: dict[str, bytes | list[bytes]] = {
    "utf_8": b"\xef\xbb\xbf",
    "utf_16": [b"\xff\xfe", b"\xfe\xff"],
    "utf_7": [b"+/v8", b"+/v9", b"+/v+"],
}


def identify(sequence: bytes) -> tuple[str | None, bytes]:
    for name in MARKS:
        marks: bytes | list[bytes] = MARKS[name]
        if isinstance(marks, bytes):
            if sequence[: len(marks)] == marks:
                return name, marks
        else:
            for mark in marks:
                if sequence[: len(mark)] == mark:
                    return name, mark
    return None, b""


def count(marks: bytes | list[bytes]) -> int:
    if isinstance(marks, bytes):
        return 1
    return len(marks)


def longest(marks: bytes | list[bytes]) -> bytes:
    if isinstance(marks, list):
        best = b""
        for mark in marks:
            if len(mark) > len(best):
                best = mark
        return best
    return marks


for sample in [b"\xff\xfeab", b"\xef\xbb\xbfab", b"+/v9x", b"ab"]:
    name, mark = identify(sample)
    print(name is None, name or "-", mark)
print([count(MARKS[name]) for name in MARKS], count(b""), count([b"q"]))
print(longest(b"one"), longest([b"a", b"abc", b"ab"]), longest(MARKS["utf_7"]))
single: bytes | list[bytes] = b"x"
print(isinstance(single, bytes), isinstance(single, list))
single = [b"x", b"y"]
print(isinstance(single, bytes), isinstance(single, list), count(single))
