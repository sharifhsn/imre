def sink(value: int = 17) -> int:
    return value


def send(drop: bool, **options: int) -> int:
    options = {"value": sink(**options)}
    return sink(**options)


print(send(False, value=9), send(True, value=9))
