class Frame:
    def __init__(self, key: int):
        self.key = key


class Packet:
    __slots__ = ("text", "count")
    text: str
    count: int

    def __init__(self, label: str):
        self.text = label
        self.count = len(label)


def inspect(item: object | None) -> str:
    match item:
        case Packet(text=label, count=n):
            return label + str(n)
        case _:
            return "skip"


def check() -> None:
    value = Packet("雪")
    print(inspect(value), inspect("text"), inspect(Frame(6)), inspect(None), inspect(2))


check()
