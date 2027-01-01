from typing import override


class Base:
    def price(self, x: int) -> int:
        return x


class Premium(Base):
    @override
    def price(self, x: int) -> int:
        return x + 10


class Budget(Base):
    @override
    def price(self, x: int) -> int:
        return x - 2


class Other:
    def price(self, x: int) -> int:
        return 0


class Spare(Other):
    @override
    def price(self, x: int) -> int:
        return eval("x")


def total(value: Base) -> int:
    return value.price(7)


Spare()
print(total(Base()), total(Premium()), total(Budget()))
print(Premium().price(5))
