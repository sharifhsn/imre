def sink(value: int = 17) -> int:
    return value


def send(drop: bool, **options: int) -> int:
    for i in range(int(drop)):
        options = {}
    return sink(**options)


print(send(False, value=9), send(True, value=9))
