"""An inherited initializer binds a class factory to the concrete child."""


class Item:
    label = "base"

    def __init__(self, n: int) -> None:
        text: str = ""
        if n > 0:
            assert n != 9, f"not nine: {n}"
            text, n = self.convert(n)
            if n > 5:
                assert text != "", "expected text"
                text = text + "!"
        elif n == 0:
            assert not text
        else:
            raise ValueError("invalid")
        self.text: str = text
        self.n: int = n

    @classmethod
    def convert(cls, n: int) -> tuple[str, int]:
        print("convert", n)
        return (cls.label, n + 1)


class Child(Item):
    label = "child"


class Other(Item):
    @classmethod
    def convert(cls, n: int) -> tuple[str, int]:
        print("other", n)
        return ("other", n * 3)


def show(item: Item) -> None:
    print(item.text, item.n)


def run() -> None:
    show(Item(1))
    show(Child(6))
    show(Other(2))
    show(Child(0))
    for item in [Item(1), Child(6), Other(2), Child(0)]:
        print(item.text, item.n)
    child = Child(2)
    siblings = [Other(1), child]
    siblings[1].n = 17
    print(child.n, child is siblings[1], siblings[0].text)
    siblings.append(Item(4))
    print(siblings[2].n)
    try:
        Item(9)
    except AssertionError as error:
        print("asserted", str(error))
    try:
        Other(-1)
    except ValueError as error:
        print("raised", str(error))


run()
