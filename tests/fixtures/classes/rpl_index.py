import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(this, *, step: int) -> int:
        this.value += step
        return this.value * 3


a = Meter(8, "flag")
print(copy.replace(a, step=3), a.value)
