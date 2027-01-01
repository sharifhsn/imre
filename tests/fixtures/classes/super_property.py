"""Descriptor lookup starts after the declaring class on the original receiver."""


class Base:
    def __init__(self, n: int) -> None:
        self.n = n

    def offset(self) -> int:
        return 1

    @property
    def total(self) -> int:
        self.n += 1
        return self.n + self.offset()


class Middle(Base):
    @property
    def total(self) -> int:
        return 2 * super().total

    def original(self) -> int:
        return super().total


class Child(Middle):
    def offset(self) -> int:
        return 10

    @property
    def total(self) -> int:
        return 100 + super().total


class Grandchild(Child):
    def offset(self) -> int:
        return 20


def use(obj: Base) -> int:
    return obj.total


def main() -> None:
    obj = Grandchild(2)
    print(use(Base(1)), use(Middle(2)), use(Child(2)))
    print(obj.total, obj.original(), use(obj), obj.n)


main()
