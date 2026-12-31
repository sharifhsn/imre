class Field:
    def __init__(self, /, **marks: int) -> None:
        self.m = len(marks)


class Other(Field):
    def __init__(self) -> None:
        super().__init__(self=1)


def effect(n: int) -> int:
    print(n)
    return n


try:
    print(Other().m)
except TypeError as error:
    print(str(error))
except ValueError as error:
    print("value", str(error))
