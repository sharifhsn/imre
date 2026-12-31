class Parcel:
    __match_args__ = ("label", "priority")
    priority: int
    label: str

    def __init__(self, n: int, text: str):
        self.priority = n
        self.label = text


p = Parcel(3, "a")
match p:
    case Parcel(x):
        print(x)
    case _:
        print("miss")
