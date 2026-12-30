class Field:
    def __init__(self, /, **marks: int) -> None:
        self.m = len(marks)


def effect(n: int) -> int:
    print(n)
    return n


try:
    print(Field(self=8).m)
except TypeError as error:
    print(str(error))
except ValueError as error:
    print("value", str(error))
