def compare(before: tuple[int, ...], *received: int) -> None:
    print(received is before)
    received = (8, 9)
    print(received is before, len(before), len(received))


def run(values: tuple[int, ...]) -> None:
    compare(values, *values)
    print(values[0])


run((1, 2))
