class Parcel:
    __slots__ = ("priority", "label")
    __match_args__ = ("label", "priority")
    priority: int
    label: str

    def __init__(self, n: int, text: str):
        self.priority = n
        self.label = text


def show(item: Parcel):
    match item:
        case Parcel("skip", _):
            print("skipped")
        case Parcel(title, rank) if rank > 2:
            print(title, rank)
        case Parcel(tag, priority=n):
            print(n, tag)
        case _:
            print("missing")


show(Parcel(1, "skip"))
show(Parcel(6, "🧭"))
show(Parcel(1, "low"))
