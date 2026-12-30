class Choices:
    __slots__ = ("name", "width")
    name: str
    width: int

    def __init__(self, name: str):
        self.name = name
        self.width = len(name)


def describe(value: object | None, show: bool) -> str:
    if value is not None and show and isinstance(value, Choices):
        return value.name + " (" + str(value.width) + ")"
    return "hidden"


def check() -> None:
    item = Choices("雪")
    print(describe(item, True), describe(item, False))
    print(describe(None, True), describe("unknown", True))


check()
