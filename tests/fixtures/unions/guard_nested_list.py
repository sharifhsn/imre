class Stage:
    number: int

    def __init__(self, number: int) -> None:
        self.number = number


def read(value: object | None) -> int:
    if isinstance(value, Stage):
        return value.number
    return -1


def go() -> None:
    p = Stage(8)
    row: list[object] = [p, 5, "other", Stage(7)]
    p.number = 58
    for x in row:
        print(read(x))


go()
