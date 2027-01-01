"""Mixed word widths, sign extension, and Python's unbounded XOR."""

edge = 1 << 62
high = 1 << 63
values = [
    -(1 << 145),
    -high,
    -edge - 1,
    -edge,
    -1,
    0,
    1,
    edge - 1,
    edge,
    edge + 1,
    high - 2,
    high - 1,
    high,
    (1 << 142) + 3,
]


def combine(left: int, right: int) -> int:
    return left ^ right


for a in values:
    for b in values:
        result = combine(a, b)
        print(result, combine(result, b), combine(b, a))
