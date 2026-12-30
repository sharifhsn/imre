class Parcel:
    __match_args__ = ("label", "priority")
    priority: int
    label: str

    def __init__(self, n: int, text: str):
        self.priority = n
        self.label = text


def next_value() -> Parcel:
    print("called")
    return Parcel(8, "go")


match next_value():
    case Parcel(x, y):
        print(x, y)
    case _:
        print("miss")
