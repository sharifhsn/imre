"""Class annotations alone leave ordinary instance fields absent."""


class Cell:
    value: int
    note: str

    def set_value(self, n: int) -> None:
        self.value = n


def run() -> None:
    a = Cell()
    b = Cell()
    print(hasattr(a, "value"), hasattr(b, "note"))
    try:
        print(a.value)
    except AttributeError as exc:
        print(str(exc))
    a.set_value(0)
    b.note = "yes"
    print(a.value, b.note, hasattr(b, "value"), hasattr(a, "note"))
    del a.value
    a.value = 1 << 111
    print(a.value)


run()
