"""Every index around both ends, for each kind of list, reading and writing."""


class Box:
    def __init__(self, n: int) -> None:
        self.n = n


def ints(xs: list[int], i: int) -> None:
    try:
        old = xs[i]
        xs[i] = old + 1
        xs[i] += 10
        print(i, old, xs)
    except IndexError as e:
        print(i, e, xs)


def floats(xs: list[float], i: int) -> None:
    try:
        old = xs[i]
        xs[i] = old + 0.5
        xs[i] *= 2.0
        print(i, old, xs)
    except IndexError as e:
        print(i, e, xs)


def bools(xs: list[bool], i: int) -> None:
    try:
        old = xs[i]
        xs[i] = not old
        print(i, old, xs)
    except IndexError as e:
        print(i, e, xs)


def texts(xs: list[str], i: int) -> None:
    try:
        old = xs[i]
        xs[i] = old + "!"
        print(i, old, xs, sorted(xs))
    except IndexError as e:
        print(i, e, xs)


def boxes(xs: list[Box], i: int) -> None:
    try:
        old = xs[i]
        xs[i] = Box(old.n + 1)
        print(i, old.n, [b.n for b in xs])
    except IndexError as e:
        print(i, e, len(xs))


def nested(xs: list[list[int]], i: int, j: int) -> None:
    try:
        xs[i][j] += 5
        print(i, j, xs[i][j], sum([sum(x) for x in xs]))
    except IndexError as e:
        print(i, j, e, len(xs))


def pairs(xs: list[tuple[int, float]], i: int) -> None:
    try:
        old = xs[i]
        xs[i] = (old[0] + 1, old[1])
        print(i, old[0], old[1], xs[i][0], len(xs))
    except IndexError as e:
        print(i, e, len(xs))


def ends(xs: list[int], ys: list[str]) -> None:
    try:
        xs[-1], xs[0] = (xs[0], xs[-1])
        print(xs[-1], xs[-2], ys[-1], ys[-3])
    except IndexError as e:
        print(e, xs)


huge = [10**18, 2**61, 2**62 - 1, 2**62, 2**63 - 1, 2**63, 2**64, 10**30]
for n in range(11):
    for i in [*range(-2 * n - 3, 2 * n + 4), *huge, *[-h for h in huge], -2**62 - 1]:
        ints([k * 3 for k in range(n)], i)
        ints([10**20 + k for k in range(n)], i)
        floats([k / 4 for k in range(n)], i)
        bools([k % 3 == 0 for k in range(n)], i)
        texts([chr(97 + k) for k in range(n)], i)
        boxes([Box(k) for k in range(n)], i)
        pairs([(k, k / 2) for k in range(n)], i)
        nested([[k, k + 1] for k in range(n)], i, -1)
        nested([[k, k + 1] for k in range(n)], -1, i)
    ends(list(range(n)), [str(k) for k in range(n)])
xs = list(range(20))
while xs:
    if len(xs) % 3:
        xs.pop()
    else:
        xs[-1] += 1
        xs.append(xs[-2])
        xs.pop()
        xs.pop()
    print(len(xs), xs[-1] if xs else None)
