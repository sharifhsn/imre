import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, *, step: int = 2, tag: str = "next") -> "Meter":
        return Meter(self.value + step, self.label + tag)


def replace(item: Meter, *, step: int = 2) -> Meter:
    print("local")
    return item


print(replace(Meter(1, "a"), step=7).value)
