"""Format record fields at conversion time, retaining the input across callbacks."""


class Item:
    def __init__(self, name: str):
        self.name = name

    def __repr__(self) -> str:
        print("render", self.name)
        if self.name == "bad":
            raise ValueError("invalid name")
        return "item(%s)" % self.name


def mark() -> int:
    print("ready")
    return 7


def show(items: list[Item]) -> None:
    print("items=%r n=%d" % (items, mark()))
    print("%.7s %a" % (items, items))


show([Item("café"), Item("🐍")])
show([])
try:
    show([Item("bad")])
except ValueError as exc:
    print(str(exc))
