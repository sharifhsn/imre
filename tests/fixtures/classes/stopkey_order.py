class Flag:
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


class Icon(Flag):
    def __eq__(self, other: object) -> bool:
        return True


def load(n: int) -> Flag:
    print("load", n)
    if n == 42:
        return Icon(n)
    return Flag(n)


for i in range(40, 44):
    try:
        print(hash(load(i)))
    except TypeError as e:
        print(str(e))
