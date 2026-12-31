def sink(value: int = 17) -> int:
    return value


def send(drop: bool, **options: int) -> int:
    extras = {"value": 5}
    def read(**options: int) -> int:
        return sink(**options)
    return read(**extras) + sink(**options)


print(send(False, value=9), send(True, value=9))
