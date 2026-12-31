def sink(value: int = 17) -> int:
    return value


def send(drop: bool, **options: int) -> int:
    n = sink(**options)
    options = {"value": 5}
    return n + sink(**options)


print(send(False, value=9), send(True, value=9))
