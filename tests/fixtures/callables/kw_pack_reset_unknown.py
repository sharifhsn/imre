def sink(value: int = 17) -> int:
    return value


def send(drop: bool, **options: int) -> int:
    if drop:
        options = {}
    return sink(**options)


try:
    print(send(False, item=9))
except TypeError as exc:
    print(str(exc))
