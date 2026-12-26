"""An index that changes the lists it reads from, and rows whose container is their only owner."""


class Cell:
    def __init__(self, n: int) -> None:
        self.n = n
        self.row = [n, n + 1, n + 2]
        self.name = f"cell number {n} with a long name"


def drop(g: list[list[int]]) -> int:
    g[0] = [100, 200, 300]
    return 1


def fresh(k: int) -> list[list[int]]:
    return [[i * 10 + j + k for j in range(4)] for i in range(4)]


def reads() -> None:
    g = fresh(0)
    print(g[len(g) - 1][g.pop()[0] % 3], len(g))
    g = fresh(1)
    print(g[0][drop(g)], g[0][1])
    g = fresh(2)
    print(g[0 + 0][drop(g) + 0], g[0])
    g = fresh(3)
    print(g[1 - 1][(k := 2)] + g[k - 1][k - 1], k)
    g = fresh(4)
    print(g[-1 + len(g)][sum([drop(g) for _ in range(2)])], g[0])
    g = fresh(5)
    print(g[g[g[0][0] % 4][1] % 4][g[1][g[0][0] % 4] % 4])


def stores() -> None:
    g = fresh(0)
    g[0 + 0][1 + 1] = drop(g)
    print(g)
    g = fresh(0)
    g[0][drop(g)] = 5
    print(g)
    g = fresh(0)
    g[0 + 0][1] += drop(g)
    print(g)
    g = fresh(0)
    g[1 - 1][g[1][0] % 4] += g[2 - 1][3] * 2
    g[0 - 1][0 - 1] *= 3
    print(g)
    t = [["ab" * 20, "cd" * 20], ["ef" * 20, "gh" * 20]]
    for i in range(1, 3):
        t[i - 1][2 - i] = t[2 - i][i - 1] + t[i - 1][2 - i]
        t[i - 1][0] = t[i - 1][0] + "!"
    print(t)


def cells() -> None:
    a = [Cell(i) for i in range(6)]
    for i in range(1, 6):
        a[i - 1].n += a[6 - i].n
        a[i - 1].row[i % 3] = a[(i * 2) % 6].row[(i * 5 - 2) % 3]
        a[i - 1], a[6 - i] = a[6 - i], a[i - 1]
        a[i] = Cell(a[i - 1].n)
        print(a[i - 1].name, a[i].name, len(a[i - 1].row), a[i - 1].row)
    b = a[2 + 1]
    a.clear()
    print(b.name, b.row)
    try:
        print(a[1 - 1].name)
    except IndexError as e:
        print(e)


def errors() -> None:
    g = fresh(0)
    for i, j in [(9, 0), (0, 9), (-9, 0), (0, -9), (2**70, 0), (0, 2**70)]:
        try:
            print(g[i + 1][j + 1])
        except IndexError as e:
            print(e)
        try:
            g[i + 1][j + 1] = 1
        except IndexError as e:
            print(e)
        try:
            print(g[i // 1][1 // (j - 9)])
        except (IndexError, ZeroDivisionError) as e:
            print(e)
    print(g)


for _ in range(3):
    reads()
    stores()
    cells()
    errors()
