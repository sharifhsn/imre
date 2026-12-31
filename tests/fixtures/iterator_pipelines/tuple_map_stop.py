def convert(n: int) -> str:
    print(n)
    if n < 0:
        raise StopIteration("stop")
    return str(n)


print(tuple(map(convert, [3, 2, -1, 4])))
