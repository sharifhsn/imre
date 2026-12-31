import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, *, step: int = 2, tag: str = "next") -> "Meter":
        return Meter(self.value + step, self.label + tag)


def alter(entry: Meter) -> Meter:
    def change(step: int) -> Meter:
        return copy.replace(entry, step=step)
    return change(6)


print(alter(Meter(4, "old")).value)
