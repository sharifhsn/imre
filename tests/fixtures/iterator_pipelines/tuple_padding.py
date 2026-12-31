def extend(row: tuple[str, str], n: int) -> tuple[str, ...]:
    return row + ("",) * (n - len(row))


def pad(n: int) -> None:
    row = ("α", "ß")
    r = extend(row, n)
    print(r, r is row, r[0], r[-1], len(r))


for n in [-1, 0, 1, 2, 3, 6, 35]:
    pad(n)


def exercise(n: int) -> None:
    empty = ()
    a = [2]
    t = (a,)
    u = t * n
    v = n * t
    a.append(3)
    print(u, u is t, v is u, u is empty, id(t) == id(u))
    if n > 1:
        u[0].append(4)
        print(u, v, u[-1] is t[0])
    print(id(empty) == id(()), t + u, (u + ()) is u, (() + v) is v)


for n in [-1, 0, 1, 2, 5]:
    exercise(n)
