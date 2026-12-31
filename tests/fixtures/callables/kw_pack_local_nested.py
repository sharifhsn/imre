def take(value: int = 17) -> int:
    return value


def dispatch(base: int) -> int:
    def inner(**items: int) -> int:
        def child(**items: int) -> int:
            return items["value"]
        return child(value=9) + items["value"]

    return inner(value=5)


print(dispatch(6))
