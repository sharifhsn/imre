def sink(value: int = 17) -> int:
    return value


def send(drop: bool, **options: int) -> int:
    result = sink(**options)
    options = {}
    return result + sink(**options)


print(send(False, value=9), send(True, value=9))
