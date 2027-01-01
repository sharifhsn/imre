"""Infer the result of an inner special method before binding the next one."""


class Offset:
    def __init__(self, x: int):
        self.x = x

    def __add__(self, rhs):
        return Offset(self.x + rhs.x)

    def __sub__(self, rhs):
        return self + rhs * -1

    def __mul__(self, factor):
        return Offset(self.x * factor)

    __rmul__ = __mul__


print((Offset(8) - Offset(3)).x)
print(((-2) * Offset(7)).x)
