import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, *, step: int = 2, tag: str = "next") -> "Meter":
        return Meter(self.value + step, self.label + tag)


class Gauge(Meter):
    def __replace__(self, *, step: int = 7, tag: str = "child") -> Meter:
        return Meter(self.value * step, self.label + tag)


def process(x: Meter) -> None:
    y = copy.replace(x)
    print(y.value, y.label)


process(Meter(3, "a"))
process(Gauge(4, "b"))
