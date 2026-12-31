class Field:
    def __init__(self, **marks: int) -> None:
        self.m = len(marks)


def effect(n: int) -> int:
    print(n)
    return n


items = {'self': effect(1), 'x': effect(2)}
try:
    print(Field(**items).m)
except TypeError as error:
    print(str(error))
except ValueError as error:
    print("value", str(error))
