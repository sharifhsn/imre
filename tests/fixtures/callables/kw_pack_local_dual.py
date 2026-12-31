def take(value: int = 17) -> int:
    return value


def dispatch(base: int) -> int:
    def inner(x: int, *args: int, y: int, **items: int) -> int:
        return x + len(args) + y + items["v"] + base

    return inner(1, 2, 3, v=2, y=4)


print(dispatch(6))
