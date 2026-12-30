def take(value: int = 17) -> int:
    return value


def dispatch(base: int) -> int:
    def inner(**items: int) -> int:
        try:
            return take(value=3, **items)
        except TypeError:
            return -1

    return inner(value=5)


print(dispatch(6))
