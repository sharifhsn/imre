class Parcel:
    __match_args__ = ("priority", "label")
    priority: int
    label: str

    def __init__(self, n: int, text: str):
        self.priority = n
        self.label = text


p = Parcel(3, "a")
match p:
    case Parcel(x, y):
        print(x, y)
    case _:
        print("miss")
