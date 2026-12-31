def take(value: int = 17) -> int:
    return value


def dispatch(**items: int) -> int:
    def inner(**items: int) -> int:
        return take(**items)

    return inner(value=5) + take(**items)


print(dispatch(value=9))
