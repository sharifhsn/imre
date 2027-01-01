"""Exercise the signed-immediate boundary through arithmetic, hashes and aliases."""
import random


def either(n: int, flag: bool) -> int | bool:
    if flag:
        return n
    return False


def inspect(n: int, ref: int) -> None:
    values = [n, n, -n]
    keys = {ref: "one"}
    keys[n] = "two"
    s = {n}
    s.add(ref)
    print(n, ref, n == ref, n.bit_length(), n.bit_count())
    print(len(s), ref in s, n in s, len(keys), keys[ref])
    print(sum(values), n ^ ref, (n ^ -1) ^ -1, n | 3, n & 255)
    print(hash(n) == hash(ref), repr(either(n, True)))
    print(n + 2, n - 3, n * n, n // 7, n % 7)
    print(n < ref + 1, ref <= n, n != 0, bool(n))


def run() -> None:
    random.seed(77)
    for literal in [4611686018427387904, 4611686018427387905, 9223372036854775807]:
        # Compare an inline source literal against a parsed decimal owner.
        inspect(literal, int(str(literal)))
    high = 1 << 62
    for low in [0, 1, 2, 3, 4, 7, 8, 9, high - 2, high - 1]:
        ref = int(str(high + low))
        inspect((high | low) ^ 0, ref)
    for width in [62, 63, 64, 65]:
        for i in range(10):
            n = random.getrandbits(width)
            inspect(n, int(str(n)))
    for n in [-high - 1, -high, -1, 0, high - 1, high * 2, 1 << 130]:
        inspect(n ^ 0, n)


run()


def combine(a: int, b: int) -> None:
    print(a & b, a | b, a ^ b)


def pairs() -> None:
    # Generate the same positive values through a computed scalar and a
    # parsed value, and cross both sides of the signed-immediate range.
    h = 1 << 62
    values = [0, 1, -1, -h, -h - 1, h - 1, h, h + 1, 2 * h - 1, 2 * h, 1 << 130]
    for low in [0, 1, 2, (1 << 61) - 1, 1 << 61, h - 1]:
        n = (h | low) ^ 0
        for other in values:
            combine(n, other)
            combine(other, n)
            combine(n, other ^ 0)


pairs()
