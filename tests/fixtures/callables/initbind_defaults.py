class Field:
    def __init__(self, n: int = 3, **marks: int) -> None:
        self.m = len(marks) + n


def effect(n: int) -> int:
    print(n)
    return n


try:
    print(Field(x=effect(2)).m)
except TypeError as error:
    print(str(error))
except ValueError as error:
    print("value", str(error))
