def step(value: int) -> int:
    print(value)
    return value + 1


def sequence(*values: int) -> None:
    values = (step(values[0]), step(len(values)), step(values[-1]))
    print(values[0], values[1], values[2])


sequence(8, 3)
