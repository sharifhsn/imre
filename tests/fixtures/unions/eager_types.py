"""Eager type unions use the same tagged records as inline annotations."""


class Stamp:
    def __init__(self, name: str) -> None:
        self.name = name


Identifier = Stamp | str
Alternate = str | Stamp
Reading = int | float
OptionalText = str | None


def show(value: Identifier) -> str:
    if isinstance(value, str):
        return value
    return value.name


def reverse(value: Alternate) -> str:
    return show(value)


def read(value: Reading) -> None:
    print(value)


def text(value: OptionalText) -> None:
    print(value)


print(show(Stamp("north")), reverse("south"))
read(3.125)
read(1 << 100)
text(None)
text("west")
