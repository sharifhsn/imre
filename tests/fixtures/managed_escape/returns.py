# Tuple-returning producers whose callers unpack: the escape pass gives each a
# multi-value clone (return slots). Exercises recursion between unpacks, an
# exception while the returned tuple is formed, a returned element that calls
# other slot-writing producers, and tuples that escape (kept as tuples).


def split(n: int) -> tuple[str, int]:
    if n <= 0:
        return "z", 0
    head, rest = split(n - 1)
    return head + str(n), rest + n


def pick(n: int) -> tuple[int, int]:
    a, b = split(n)
    c, d = split(n + 1)
    return len(a) + d, b + len(c)


def boom(n: int) -> int:
    if n == 3:
        raise ValueError("boom")
    return n


def partial(n: int) -> tuple[int, int]:
    return n, boom(n)


def nested(n: int) -> tuple[int, int]:
    # The second element calls a slot-writing producer after the first element was formed.
    return pick(n)[0], pick(n + 1)[1]


def keep(n: int) -> tuple[int, int]:
    return n, n * 2


def main() -> None:
    total = 0
    for i in range(6):
        x, y = pick(i)
        total += x * 31 + y
        try:
            p, q = partial(i)
            total += p + q
        except ValueError:
            total += 1000
        u, v = nested(i)
        total += u - v
    t = keep(5)
    s = keep(5)
    print(f"{total} {t == s} {t[0]} {t[1]} {len(t)}")
    w, z = split(3)
    print(f"{w} {z}")


main()
