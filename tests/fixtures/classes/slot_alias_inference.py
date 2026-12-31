"""Either spelling supplies evidence for a shared operator implementation."""


class Vector:
    def __init__(self, number: int) -> None:
        self.value = number

    def __mul__(self, scale):
        return Vector(self.value * scale)

    __rmul__ = __mul__


class Delta:
    def __init__(self, number: int) -> None:
        self.value = number

    def __add__(self, offset):
        return self.value + offset

    __radd__ = __add__


print((Vector(7) * -3).value)
print(4 + Delta(12))
