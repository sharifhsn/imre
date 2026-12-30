import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, *, step: int = 2, tag: str = "next") -> "Meter":
        if step > 2:
            raise ValueError(self.label)
        return Meter(self.value + step, self.label + tag)


try:
    copy.replace(Meter(2, "a"), step=3)
except ValueError as exc:
    print(str(exc))
