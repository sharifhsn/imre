import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, *, obj: int = 2, tag: str = "next") -> "Meter":
        return Meter(self.value + obj, self.label + tag)


a = Meter(3, "s")
b = copy.replace(a, obj=5, tag="X")
print(a.value, a.label, b.value, b.label, a is b)
