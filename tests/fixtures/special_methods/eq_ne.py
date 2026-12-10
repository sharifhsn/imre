class Point:
    def __init__(self, x: int, y: int) -> None:
        self.x = x
        self.y = y

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Point):
            return NotImplemented
        return self.x == other.x and self.y == other.y


class Label:
    def __init__(self, text: str) -> None:
        self.text = text

    def __eq__(self, other: object) -> bool:
        if isinstance(other, Label):
            return self.text == other.text
        if isinstance(other, str):
            return self.text == other
        return NotImplemented

    def __ne__(self, other: object) -> bool:
        print("Label.__ne__")
        result = self.__eq__(other)
        if result is NotImplemented:
            return NotImplemented
        return not result


class Plain:
    def __init__(self, tag: int) -> None:
        self.tag = tag


def main() -> None:
    a = Point(1, 2)
    b = Point(1, 2)
    c = Point(2, 1)
    print(a == b, a != b, a == c, a != c)
    print(a == a, a != a)
    # NotImplemented from both sides falls back to identity.
    print(a == 3, a != 3, 3 == a, 3 != a)
    print(a == "p", a != "p")
    p = Plain(1)
    print(a == p, a != p, p == a, p != a)
    left = Label("x")
    right = Label("x")
    print(left == right, left != right)
    print(left == "x", "x" == left, left == "y", "y" != left)
    print(left == a, a == left, left != a, a != left)
    print(left == 1, left != 1)


main()
