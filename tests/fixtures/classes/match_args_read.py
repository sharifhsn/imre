class Parcel:
    __match_args__ = ("label", "priority")
    priority: int
    label: str

    def __init__(self, n: int, text: str):
        self.priority = n
        self.label = text


print(Parcel.__match_args__, Parcel(7, "first").__match_args__)
