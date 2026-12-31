class Root:
    def __init__(self, value: int, *, scale: int) -> None:
        self.x = value * scale


class Add(Root):
    def __init__(self, value: int, *, scale: int) -> None:
        super().__init__(value, scale=scale)
        self.x = value + scale


def make(cls: type[Root], values: dict[str, int]) -> None:
    try:
        item = cls(**values)
        print(item.x)
    except TypeError as error:
        print(str(error))


def test(cls: type[Root]) -> None:
    make(cls, {"value": 5, "scale": 7})
    make(cls, {"value": 3})
    make(cls, {"scale": 4})
    make(cls, {"values": 2, "scale": 5})
    make(cls, {"self": 7})


test(Root)
test(Add)
