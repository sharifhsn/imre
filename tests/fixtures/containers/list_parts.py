# Integer storage may hold tagged immediates or owned arbitrary-precision values.
def combine(source: list[int], a: int, b: int, x: int) -> list[int]:
    return source[:a] + [x, x - 1] + source[b:] + source[a:b] + source


def rows(
    source: list[list[int]], index: int, left: int, row: list[int]
) -> list[list[int]]:
    return source[:index] + [[left] + row] + source[index + 1 :]


def examples() -> None:
    large = 1 << 131
    values = [large, -large, 3, 4, 0]
    for a in [-large, -6, -1, 0, 1, 5, 8, large]:
        for b in [-large, -5, -1, 0, 3, 5, 8, large]:
            result = combine(values, a, b, large)
            print(len(result), sum(result))
    selected = combine(values, 3, -1, 7)
    values[0] = 0
    values.clear()
    print(selected)
    empty: list[int] = []
    print(empty + empty)
    print([] + [large, -large] + empty)
    print(empty + [12] + [large])
    c = [large, -33]
    r = [c, [2], c, empty]
    now = rows(r, 1, large, c)
    c[1] = 22
    empty.append(9)
    r.clear()
    for row in now:
        print(row)
    now[0].append(large)
    print(now[2])
    print(now[1])


def later(source: list[int]) -> list[int]:
    source.clear()
    source.append(31)
    return source


def index(source: list[int]) -> int:
    source[0] = -121
    return 0


def guarded() -> None:
    original = [1, 2, 3]
    print(original[:] + later(original))
    print(original)
    print(original + [99] + later(original))
    print(original[:] + [index(original)] + original)
    step = 0
    try:
        print(original[::step] + later(original))
    except ValueError:
        print("invalid", original)
    print(original[::-1] + original[::2])
    original.extend([10, 20, 30])
    print(original[: index(original)] + original[index(original) :])
    print([*original, 4] + [2] + original)
    print(original + original)


def more() -> None:
    floats = [1.0, -0.0, 2.25]
    print(floats[:2] + [3.5] + floats[2:])
    bits = [True, False, False]
    print(bits[:1] + bits + [True])
    data = [b"ABC", b"K"]
    print(data[1:] + [b"XY"] + data[:])
    print([7] + list(range(3)) + [0])
    values = list(range(10000))
    print(sum(values[:5000] + [1 << 89] + values[5010:] + values))


examples()
guarded()
more()
