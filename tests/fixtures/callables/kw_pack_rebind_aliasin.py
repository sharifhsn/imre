def sink(value: int = 17) -> int:
    return value


def send(drop: bool, **options: int) -> int:
    before = options
    if drop:
        options = {}
    return sink(**options) + sink(**before)


print(send(False, value=9), send(True, value=9))
