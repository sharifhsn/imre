class Base:
    def __init__(self, value: int) -> None:
        self.value = value

    def __eq__(self, other: object) -> bool:
        print("Base.__eq__")
        if not isinstance(other, Base):
            return NotImplemented
        return self.value == other.value

    def __lt__(self, other: "Base") -> bool:
        print("Base.__lt__")
        return self.value < other.value

    def __gt__(self, other: "Base") -> bool:
        print("Base.__gt__")
        return self.value > other.value


class Child(Base):
    def __eq__(self, other: object) -> bool:
        print("Child.__eq__")
        if not isinstance(other, Base):
            return NotImplemented
        return self.value == other.value

    def __gt__(self, other: "Base") -> bool:
        print("Child.__gt__")
        return self.value > other.value


class Quiet(Base):
    pass


def compare(left: Base, right: Base) -> None:
    print(left == right, left != right, left < right)


def main() -> None:
    base = Base(1)
    child = Child(1)
    quiet = Quiet(2)
    # A subclass on the right is asked first.
    print(base == child)
    print(child == base)
    print(base < child)
    print(base != child)
    # An inherited method runs for the subclass.
    print(quiet == base, base == quiet, quiet < base, quiet > base)
    compare(base, child)
    compare(child, quiet)
    compare(quiet, quiet)


main()
