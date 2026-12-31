"""Carry packed results across dictionary/set lookups and signed overflow."""


def check(a: int, b: int) -> None:
    memo = {a: 1, b: 2}
    seen = {a, b}
    mixed = a ^ b
    left = mixed ^ b
    right = mixed ^ a
    memo[left] = 3
    seen.add(right)
    print(len(memo), memo[a], memo[right], len(seen), left in seen, right in seen)
    print(a & b, a | b, mixed, a - b, a * b, a // b, a % b)
    print(left == a, right == b, left < right, mixed.bit_length())


def run() -> None:
    for n in [62, 63, 64, 127, 128, 250]:
        value = 1 << n
        check(value, value)
        check(value - 1, -value)
        check(-value, -1)
        check(value, 13)
        check(-value - 1, value + 1)


run()
