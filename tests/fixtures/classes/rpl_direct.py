import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, *, step: int = 2, tag: str = "next") -> "Meter":
        return Meter(self.value + step, self.label + tag)


a = Meter(3, "s")
b = a.__replace__(step=4, tag="D")
print(a.value, a.label, b.value, b.label, a is b)
