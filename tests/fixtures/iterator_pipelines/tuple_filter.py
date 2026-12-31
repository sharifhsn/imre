def keep(value: int) -> bool:
    print("keep", value)
    return value % 3 != 0


def encode(value: int) -> str:
    print("encode", value)
    return str(value * 2)


for source in [[1, 3, 4, 9, 8], [0]]:
    print(tuple(map(encode, filter(keep, source))))
    print(tuple(filter(None, map(int, ["0", "1", "-2"]))))
