import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, /, **values: int) -> "Meter":
        return Meter(self.value + len(values), self.label)


a = Meter(3, "s")
b = copy.replace(a, step=5, self=7)
print(a.value, a.label, b.value, b.label, a is b)
