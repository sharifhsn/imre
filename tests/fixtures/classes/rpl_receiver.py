import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(this, *, step: int = 2, tag: str = "next") -> "Meter":
        return Meter(this.value + step, this.label + tag)


a = Meter(3, "s")
b = copy.replace(a, step=5, tag="X")
print(a.value, a.label, b.value, b.label, a is b)
