def key(value: int) -> int:
    print("field", value)
    return value


def compare(left: tuple[int, str], right: tuple[int, str, int]) -> None:
    print(left < right, left <= right, left > right, left >= right)
    print(right > left, right >= left, right < left, right <= left)
    print(left == right, right != left)


compare((3, "é"), (3, "é", 4))
compare((3, "b"), (3, "a", 0))
compare((3, "z"), (4, "a", 2))
print((key(3), key(5)) < (key(7),))
print((key(1),) < (key(1), key(2)) < (key(3),))
print((key(1), key(4)) < (key(0),) < (key(3),))
print(((2, "z"), 3) > ((2, "z"),))
print(() < (1,), (1,) <= ())


def letters() -> str:
    print("source")
    return "ééα.🙂"


def collect(value: str) -> None:
    seen = frozenset(value)
    print(len(seen), "é" in seen, "🙂" in seen, "α" in seen, "éα" in seen)


collect(letters())
collect("")
digits = frozenset(".0123456789")
print(len(digits), "." in digits, "4" in digits, "x" in digits)
raw = frozenset(b"xyx\xff")
print(len(raw), 120 in raw, 255 in raw)
table = {"x": 1, "y": 2}
keys = frozenset(table)
print(len(keys), "x" in keys, "z" in keys)
