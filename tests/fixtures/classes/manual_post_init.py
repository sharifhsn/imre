"""A plain post-init method runs only when explicitly called."""


class Record:
    def __init__(self, initial: int) -> None:
        self.initial = initial
        self.current: int
        self.__post_init__()

    def __post_init__(self) -> None:
        self.current = self.initial + 1


class Deferred:
    def __init__(self, value: int) -> None:
        self.value = value

    def __post_init__(self) -> None:
        self.value += 1


def cause(flag: bool) -> None:
    try:
        if flag:
            raise ValueError("outer") from RuntimeError("inner")
        raise ValueError("alone")
    except ValueError as error:
        print(str(error), str(error.__cause__))


for number in [3, 1 << 110, -(1 << 109)]:
    record = Record(number)
    print(record.initial, record.current)
    later = Deferred(number)
    print(later.value)
    later.__post_init__()
    print(later.value)

cause(False)
cause(True)
