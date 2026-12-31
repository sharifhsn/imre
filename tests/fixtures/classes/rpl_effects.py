import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, *, step: int = 2, tag: str = "next") -> "Meter":
        print("replace")
        return Meter(self.value + step, self.label + tag)


def original() -> Meter:
    print("source")
    return Meter(3, "x")


def amount() -> int:
    print("number")
    return 5


def mark() -> str:
    print("text")
    return "z"


x = copy.replace(original(), tag=mark(), step=amount())
print(x.value, x.label)
