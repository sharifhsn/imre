def take(value: int = 17) -> int:
    return value


def dispatch(delta: int, **items: int) -> int:
    def inner(**items: int) -> int:
        return take(**items) + delta

    return inner(value=2) + take(**items)


print(dispatch(9, value=5))
