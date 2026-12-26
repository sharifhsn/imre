"""Indexes counted from the end by a variable, proved negative or not."""


def last(xs: list[int], n: int) -> list[int]:
    return [xs[-i] for i in range(1, n + 1)]


def walk(xs: list[float], n: int) -> float:
    t = 0.0
    for i in range(1, n):
        t += xs[-i] * i
        xs[-i] = t
        xs[-i] += 0.5
    return t


def words(xs: list[str], n: int) -> str:
    out = ""
    for i in range(1, n):
        out += xs[-i]
        xs[-i], xs[i - 1] = xs[i - 1], xs[-i]
    return out


def down(xs: list[int], stop: int) -> int:
    t = 0
    for i in range(-1, stop, -1):
        t = t * 3 + xs[i]
        xs[i] += 1
    return t


def invert(xs: list[int], n: int) -> int:
    t = 0
    for i in range(n):
        t = t * 3 + xs[~i]
    return t


def guess(xs: list[int], k: int) -> int:
    return xs[-k] if k > 0 else xs[k]


def rows(g: list[list[int]], n: int) -> int:
    t = 0
    for i in range(1, n):
        for j in range(1, n):
            t += g[-i][-j] * j + g[i - 1][-j] - g[-i][j - 1]
            g[-i][-j] = t % 7
            g[i - 1][j - 1] += g[-j][-i]
    return t


def main() -> None:
    for size in range(7):
        for n in range(size + 3):
            for name in ["last", "walk", "words", "down", "invert", "rows"]:
                ints = [k * k for k in range(size)]
                floats = [k / 4 for k in range(size)]
                texts = [chr(97 + k) for k in range(size)]
                grid = [[(i * 7 + j) % 5 for j in range(size)] for i in range(size)]
                try:
                    if name == "last":
                        print(name, last(ints, n))
                    elif name == "walk":
                        print(name, walk(floats, n))
                    elif name == "words":
                        print(name, words(texts, n))
                    elif name == "down":
                        print(name, down(ints, -n - 1))
                    elif name == "invert":
                        print(name, invert(ints, n))
                    else:
                        print(name, rows(grid, n))
                except IndexError as e:
                    print(name, size, n, e)
                print(ints, floats, texts, [sum(r) for r in grid])
    for k in [1, 5, 6, 0, -1, -6, 2**62, 2**63, 2**80, -(2**62), -(2**80)]:
        try:
            print(k, guess([1, 2, 3, 4, 5], k))
        except IndexError as e:
            print(k, e)
    for n in [2**62, 2**63, 2**70]:
        try:
            print(last([1, 2, 3], n))
        except IndexError as e:
            print(e)


main()
