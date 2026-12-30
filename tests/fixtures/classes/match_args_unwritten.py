class Parcel:
    __match_args__ = ("label", "priority")
    priority: int
    label: str

    def __init__(self, n: int, text: str):
        self.priority = n


p = Parcel(3, "a")
match p:
    case Parcel(x, y):
        print(x, y)
    case _:
        print("miss")
p.label = "late"
match p:
    case Parcel(x, y):
        print(x, y)
    case _:
        print("miss")
