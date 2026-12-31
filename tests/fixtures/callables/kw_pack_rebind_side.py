def sink(value: int = 17) -> int:
    return value


def send(drop: bool, **options: int) -> int:
    def get() -> int:
        print("replace", drop)
        return 10
    if drop:
        options = {"value": get()}
    return sink(**options)


print(send(False, value=9), send(True, value=9))
