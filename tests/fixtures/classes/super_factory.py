from typing import Self


class Base:
    def __init__(self, n: int) -> None:
        self.n = n

    @classmethod
    def make(cls, value: int, *, offset: int = 2) -> Self:
        print("base", value, offset)
        return cls(value + offset)

    @staticmethod
    def adjust(value: int) -> int:
        return value * 2


class Mid(Base):
    @classmethod
    def make(cls, value: int, *, offset: int = 3) -> Self:
        print("mid")
        return super().make(super().adjust(value), offset=offset)


class End(Mid):
    def __init__(self, value: int) -> None:
        super().__init__(value + 10)

    @classmethod
    def make(cls, value: int, *, offset: int = 4) -> Self:
        print("end")
        return super().make(value + 1, offset=offset)


print(Base.make(1).n)
print(Mid.make(2).n)
last = End.make(3)
print(last.n, isinstance(last, End))


class Root:
    @classmethod
    def make(cls, value: int) -> Self:
        print("root")
        return cls(value)

    def __init__(self, n: int):
        self.n = n


class Label(Root):
    @classmethod
    def make(cls, value: int) -> Self:
        return super().make(value + 1)


class Derived(Label):
    def __init__(self, n: int):
        super().__init__(n * 10)


entry = Derived.make(4)
print(entry.n, isinstance(entry, Derived))
