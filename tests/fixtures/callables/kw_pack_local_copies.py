def take(value: int = 17) -> int:
    return value


def dispatch(**items: int) -> int:
    def inner(**items: int) -> int:
        items["value"] = 3
        return take(**items)

    return inner(**items) + take(**items)


print(dispatch(value=9))
