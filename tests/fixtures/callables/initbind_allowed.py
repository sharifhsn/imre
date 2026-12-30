class Field:
    def __init__(owner, **marks: int) -> None:
        owner.m = len(marks)


def effect(n: int) -> int:
    print(n)
    return n


try:
    print(Field(**{'self': 5}).m)
except TypeError as error:
    print(str(error))
except ValueError as error:
    print("value", str(error))
