class Field:
    def __init__(label, **marks: int) -> None:
        label.m = len(marks)


def effect(n: int) -> int:
    print(n)
    return n


try:
    print(Field(**{'label': 7, 'self': 3}).m)
except TypeError as error:
    print(str(error))
except ValueError as error:
    print("value", str(error))
