def effect(x: int) -> int:
    print("entered", x)
    if x == 2:
        raise ValueError("stop")
    return x


def process(*rest: int) -> None:
    try:
        rest = (effect(1), effect(2), effect(3))
    except ValueError as e:
        print("caught", e)
    print(len(rest), rest[0])


process(7)
