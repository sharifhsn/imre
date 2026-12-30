def identity(value: tuple[str, ...]) -> tuple[str, ...]:
    return value


def keep(*words: str) -> tuple[str, ...]:
    return identity(words)


def relay(*items: str) -> tuple[str, ...]:
    return keep(*items)


def check(*names: str) -> None:
    a = relay(*names)
    b = relay(*names)
    print(a is names, b is not names, a is b, id(a) == id(b))


check()
check("hello")
check("left", "right")
