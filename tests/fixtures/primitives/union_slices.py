def get(data: str | bytes) -> str | bytes:
    print("source")
    return data


def bound(index: int) -> int:
    print("bound", index)
    return index


def inspect(data: str | bytes, end: int | None) -> None:
    print(get(data)[bound(1):bound(5):bound(2)])
    print(data[:end], data[::-1], data[:0], data[-90:1000])
    print(data[(lo := 1):(hi := 4)], lo, hi)
    try:
        print(data[1:2:bound(0)])
    except ValueError as error:
        print(str(error))


inspect("µ𐐀abc", None)
inspect(b"a\x00b\xffcd", 3)
