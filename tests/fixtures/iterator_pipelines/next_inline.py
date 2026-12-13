def source() -> list[int]:
    print("source")
    return [0, 2, 3]


def default() -> int:
    print("default")
    return 99


def test(value: int) -> bool:
    print("test", value)
    if value == 3:
        raise ValueError("pulled too far")
    return value > 1


def stop(item: int) -> int:
    if item:
        raise StopIteration("callback")
    return item


def run() -> None:
    print(next((n * 2 for n in source() if test(n)), default()))
    print(next(filter(test, source()), default()))
    print(next((item for row in [[], [1, 3]] for item in row if item > 1)))
    print(next((n for n in source() if n > 10), None))
    print(next(map(int, ["42", "bad"])))
    for key in ["b", "a"]:
        pairs = [("a", "alpha"), ("b", "beta")]
        print(next(filter(lambda pair: pair[0] == key, pairs))[1])
    wanted = 4
    print(next(filter(lambda x: x == wanted, [3, 4, 5]), (wanted := 5) + 10))
    print(next((n for n in [1, 2, 3] if n == wanted), (wanted := 2) + 10))
    try:
        next(filter(stop, [1]))
    except StopIteration as stopped:
        print("filter", str(stopped))
    try:
        next(filter(None, map(stop, [1])))
    except StopIteration as stopped:
        print("map", str(stopped))
    print(next(filter(None, map(stop, [1])), 55))
    print(next((x for x in map(stop, [1])), 66))
    cursor = iter(range(3))
    print(next((s for s in cursor if s == 1)), next(cursor))
    try:
        next(n for n in source() if n > 10)
    except StopIteration:
        print("exhausted")
    try:
        next((n for n in source() if test(3)), default())
    except ValueError as error:
        print(error)


run()
