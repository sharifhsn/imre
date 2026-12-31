def take(value: int = 17) -> int:
    return value


def dispatch(base: int) -> int:
    def inner(**items: int) -> int:
        for key in items:
            print(key, items[key])
        return len(items)

    return inner(y=3, a=8, z=2)


print(dispatch(6))
