"""A closed bitwise invariant and the ways an aliased collection breaks it."""
import random


class Table:
    def __init__(self) -> None:
        self.values = [random.randrange(9223372036854775807) for _ in range(3)]


class Bits:
    def __init__(self) -> None:
        self.mask = 0

    def update(self, table: Table, index: int) -> None:
        self.mask ^= table.values[index]
        self.mask |= 4611686018427387904
        self.mask &= 9223372036854775807


def trial(bits: Bits, table: Table, index: int) -> None:
    old = bits.mask
    bits.update(table, index)
    print(bits.mask, hash(bits.mask))
    bits.mask = old


class Mutable:
    def __init__(self) -> None:
        self.values = [5, 8, 13]


class Unbounded:
    def __init__(self) -> None:
        self.mask = 7

    def update(self, table: Mutable, index: int) -> None:
        self.mask ^= table.values[index]


random.seed(4)
a = Table()
b = Bits()
b.update(a, 1)
print(b.mask)
trial(b, a, -1)
print(b.mask)
try:
    b.update(a, 4)
except IndexError:
    print(b.mask, "unchanged")

c = Mutable()
d = Unbounded()
alias = c.values
alias[1] = 1 << 110
d.update(c, 1)
print(d.mask)
alias[2] = -(1 << 127)
d.update(c, 2)
print(d.mask)
