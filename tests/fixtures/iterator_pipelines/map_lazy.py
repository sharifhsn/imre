def convert(n: int) -> str:
    print("convert", n)
    if n < 0:
        raise ValueError("bad")
    return str(n)


def run(items: list[int]) -> None:
    try:
        print(tuple(map(convert, items)))
    except ValueError as error:
        print(str(error))


run([])
run([3, 5, 7])
run([1, -2, 4])
