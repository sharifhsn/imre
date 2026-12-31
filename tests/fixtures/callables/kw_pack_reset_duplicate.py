def sink(value: int = 17) -> int:
    return value


def send(drop: bool, **options: int) -> int:
    if drop:
        options = {}
    return sink(value=41, **options)


try:
    print(send(False, value=9))
except TypeError as exc:
    print(str(exc))
print(send(True, value=9))
