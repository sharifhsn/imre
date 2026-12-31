def take(value: int = 17) -> int:
    return value


def dispatch(**options: int) -> int:
    def inner(**items: int) -> int:
        return take(**items) + take(**options)

    return inner(value=5)


print(dispatch(value=2))
