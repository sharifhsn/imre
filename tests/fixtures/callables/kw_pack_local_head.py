def take(value: int = 17) -> int:
    return value


def dispatch(base: int) -> int:
    def inner(x: int, /, **items: int) -> int:
        return x + items["x"]

    return inner(2, x=12)


print(dispatch(6))
