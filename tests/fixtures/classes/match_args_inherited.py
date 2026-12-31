class Parcel:
    __match_args__ = ("label", "priority")
    priority: int
    label: str

    def __init__(self, n: int, text: str):
        self.priority = n
        self.label = text


class Letter(Parcel):
    pass


p = Letter(3, "a")
match p:
    case Letter(x, y):
        print(x, y)
    case _:
        print("miss")
