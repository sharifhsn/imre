"""Iterating a tuple whose items are instances of different classes."""


class A:
    def __init__(self, n: int) -> None:
        self.n = n

    def name(self) -> str:
        return "A" + str(self.n)


class B:
    def __init__(self, s: str) -> None:
        self.s = s

    def name(self) -> str:
        return "B" + self.s


class C(A):
    def name(self) -> str:
        return "C" + str(self.n)


def maybe(flag: bool) -> B | None:
    return B("m") if flag else None


def main() -> None:
    for item in (A(1), B("x"), A(2)):
        print(item.name())
    pair = (A(3), B("y"))
    for item in pair:
        print(item.name(), isinstance(item, A))
    for item in (C(4), A(5), B("z")):
        print(item.name())
    names = [item.name() for item in (B("q"), C(6))]
    print(names)
    for entry in (A(7), maybe(True), None, maybe(False)):
        if entry is None:
            print("none")
        else:
            print(entry.name())


main()
