def sink(value: int = 17) -> int:
    return value


def send(drop: bool, **options: int) -> int:
    if drop:
        options = {"value": 5}
    return sink(**options)


print(send(False, value=9), send(True, value=9))
