class Settings:
    def __init__(self, x: int = 4, *, y: int = 3, **attrs: int) -> None:
        self.x = x
        self.y = y
        self.attrs = attrs

    def show(self) -> None:
        print(self.x, self.y, len(self.attrs))
        for key in self.attrs:
            print(key, self.attrs[key])


class Child(Settings):
    pass


def bind(cls: type[Settings], attrs: dict[str, int]) -> None:
    try:
        cls(8, **attrs).show()
    except TypeError as error:
        print(str(error))
    try:
        cls(y=9, **attrs).show()
    except TypeError as error:
        print(str(error))


def test(cls: type[Settings]) -> None:
    bind(cls, {})
    bind(cls, {"extra": 2, "y": 5, "more": 7})
    bind(cls, {"x": 4, "y": 2})
    bind(cls, {"self": 3})


test(Settings)
test(Child)
