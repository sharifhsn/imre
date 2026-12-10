class Counter:
    def __init__(self, count: int) -> None:
        self.count = count

    def __iadd__(self, other: int) -> "Counter":
        print("Counter.__iadd__")
        self.count += other
        return self

    def __add__(self, other: int) -> "Counter":
        print("Counter.__add__")
        return Counter(self.count + other)

    def __sub__(self, other: int) -> "Counter":
        print("Counter.__sub__")
        return Counter(self.count - other)

    def __imul__(self, other: object) -> "Counter":
        print("Counter.__imul__")
        if isinstance(other, int):
            self.count *= other
            return self
        return NotImplemented

    def __mul__(self, other: object) -> "Counter":
        print("Counter.__mul__")
        if isinstance(other, Counter):
            return Counter(self.count * other.count)
        return NotImplemented


def main() -> None:
    c = Counter(1)
    alias = c
    c += 5
    print(c.count, alias.count, c is alias)
    # No __isub__: the binary method builds a new object.
    c -= 2
    print(c.count, alias.count, c is alias)
    d = c + 1
    print(d.count)
    c *= 3
    print(c.count)
    # __imul__ declines a Counter, so __mul__ answers.
    c *= Counter(2)
    print(c.count)


main()
