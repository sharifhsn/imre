"""The first overflow resumes at the store, including through aliased parameters."""


def move(source: list[int], dest: list[int], n: int, by: int) -> int:
    i = 0
    while i < n:
        j = 0
        while j <= i:
            dest[j] = source[j] + by
            j += 1
        i += 1
    return dest[0]


def run() -> None:
    wide = 1 << 100
    for size in (3, 64, 35000):
        values = [0] * size
        alias = values
        print(move(values, alias, 3, 2), values[:3])
        alias[0] = (1 << 62) - 2
        print(move(values, alias, 3, 1), values[:3])
        print(move(alias, values, 2, 3), values[:3])
        alias[0] = 5
        print(move(alias, values, 2, 1), values[:3])
        alias[1] = wide
        out = [1, 2, 3]
        print(move(values, out, 3, 1), out)
        print(move(out, alias, 2, wide), values[:3])
        try:
            move(alias, out, 4, 1)
        except IndexError:
            print("index", out)


run()
