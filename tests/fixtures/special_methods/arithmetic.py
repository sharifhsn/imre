class Vec:
    def __init__(self, x: int, y: int) -> None:
        self.x = x
        self.y = y

    def __repr__(self) -> str:
        return f"Vec({self.x}, {self.y})"

    def __add__(self, other: object) -> "Vec":
        if isinstance(other, Vec):
            return Vec(self.x + other.x, self.y + other.y)
        return NotImplemented

    def __sub__(self, other: "Vec") -> "Vec":
        return Vec(self.x - other.x, self.y - other.y)

    def __mul__(self, other: object) -> "Vec":
        if isinstance(other, int):
            return Vec(self.x * other, self.y * other)
        return NotImplemented

    def __rmul__(self, other: object) -> "Vec":
        print("Vec.__rmul__")
        if isinstance(other, int):
            return Vec(other * self.x, other * self.y)
        return NotImplemented

    def __matmul__(self, other: "Vec") -> int:
        return self.x * other.x + self.y * other.y

    def __floordiv__(self, other: int) -> "Vec":
        return Vec(self.x // other, self.y // other)

    def __mod__(self, other: int) -> "Vec":
        return Vec(self.x % other, self.y % other)

    def __neg__(self) -> "Vec":
        return Vec(-self.x, -self.y)

    def __pos__(self) -> "Vec":
        return Vec(+self.x, +self.y)

    def __abs__(self) -> int:
        return abs(self.x) + abs(self.y)

    def __invert__(self) -> "Vec":
        return Vec(self.y, self.x)


class Bits:
    def __init__(self, value: int) -> None:
        self.value = value

    def __and__(self, other: "Bits") -> "Bits":
        return Bits(self.value & other.value)

    def __or__(self, other: "Bits") -> "Bits":
        return Bits(self.value | other.value)

    def __xor__(self, other: "Bits") -> "Bits":
        return Bits(self.value ^ other.value)

    def __lshift__(self, count: int) -> "Bits":
        return Bits(self.value << count)

    def __rshift__(self, count: int) -> "Bits":
        return Bits(self.value >> count)

    def __pow__(self, exponent: int) -> "Bits":
        result = 1
        for _ in range(exponent):
            result *= self.value
        return Bits(result)

    def __truediv__(self, other: "Bits") -> float:
        return self.value / other.value


def main() -> None:
    a = Vec(1, 2)
    b = Vec(10, 20)
    print(f"{a + b} {b - a} {a * 3} {3 * a}")
    print(f"{a @ b} {b // 3} {b % 7}")
    print(f"{-a} {+a} {abs(Vec(-3, 4))} {~a}")
    try:
        print(a + 1)
    except TypeError as error:
        print("TypeError:", error)
    try:
        print(a * a)
    except TypeError as error:
        print("TypeError:", error)
    try:
        print("x" * a)
    except TypeError as error:
        print("TypeError:", error)
    x = Bits(12)
    y = Bits(10)
    print((x & y).value, (x | y).value, (x ^ y).value)
    print((x << 2).value, (x >> 2).value, (x**2).value, x / y)
    total = Vec(0, 0)
    for step in [a, b, a]:
        total = total + step
    print(total)


main()
