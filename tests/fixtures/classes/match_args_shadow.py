class Parcel:
    __match_args__ = ("label", "priority")
    priority: int
    label: str

    def __init__(self, n: int, text: str):
        self.priority = n
        self.label = text


class Letter(Parcel):
    __match_args__ = ("priority", "label")


p = Letter(3, "a")
match p:
    case Parcel(x, y):
        print(x, y)
    case _:
        print("miss")
