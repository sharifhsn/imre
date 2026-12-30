def take(value: int = 17) -> int:
    return value


def dispatch(base: int) -> int:
    def inner(**items: int) -> int:
        return take(**items)

    return inner(value=5)


print(dispatch(6))
