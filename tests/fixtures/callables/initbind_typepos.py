class Field:
    def __init__(self, /, **marks: int) -> None:
        self.m = len(marks)


def effect(n: int) -> int:
    print(n)
    return n


def worker(new: type[Field]) -> None:
    try:
        print(new(self=9).m)
    except TypeError as error:
        print(str(error))
    except ValueError as error:
        print("value", str(error))


worker(Field)
