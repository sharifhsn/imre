import typing as t


def prepare(label: str) -> str:
    print("making", label)
    return label


class Menu:
    label: str

    def __init__(self, label: str):
        self.label = prepare(label)


class Fancy(Menu):
    def __init__(owner, label: str):
        super().__init__(label.upper())


def create(cls: type[Menu] | None, text: str) -> Menu:
    if cls is None:
        cls = t.cast("type[Menu]", Menu)
    print("calling")
    return cls(label=text)


print(create(None, "hello").label)
print(create(Fancy, "blue").label)
