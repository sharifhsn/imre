"""Cross every native integer representation in both operand orders."""


def combine(a: int, b: int) -> None:
    print(a ^ b, a & b, a | b)
    a ^= b
    print(a, a ^ b)


def run() -> None:
    values = [
        -(1 << 129),
        -(1 << 62) - 1,
        -(1 << 62),
        -17,
        -1,
        0,
        1,
        2,
        (1 << 62) - 1,
        1 << 62,
        (1 << 62) + 5,
        (1 << 63) - 1,
        1 << 63,
        (1 << 129) + 3,
    ]
    for left in values:
        for right in values:
            combine(left, right)


run()
