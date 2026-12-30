def compare(a: int, b: int) -> None:
    print(a == b, a != b, a < b, a <= b, a > b, a >= b)
    print(a == 0, 17 != a, 0 == b, b != 17)
    print(a == 4611686018427387903, -4611686018427387904 != b)
    print(a - b == 0, 0 != b - a)


def observed(value: int) -> int:
    print("observed", value)
    return value


def chained(a: int, b: int) -> None:
    print(a == observed(b) != observed(0))
    print(17 != observed(a) == observed(b))
    print(a != observed(b) < observed(a))


texts = [
    "-1267650600228229401496703205377",
    "-18446744073709551616",
    "-4611686018427387905",
    "-4611686018427387904",
    "-4611686018427387903",
    "-1",
    "0",
    "1",
    "17",
    "4611686018427387902",
    "4611686018427387903",
    "4611686018427387904",
    "18446744073709551616",
    "1267650600228229401496703205377",
]
for left in texts:
    for right in texts:
        compare(int(left), int(right))
        chained(int(left), int(right))
