import copy


class Meter:
    def __init__(self, value: int, label: str) -> None:
        self.value = value
        self.label = label

    def __replace__(self, **values: int) -> "Meter":
        return Meter(self.value + len(values), self.label)


a = Meter(3, "bad")
try:
    result = copy.replace(a, **{"self": 1})
    print(result.value)
except TypeError as err:
    print(str(err))
