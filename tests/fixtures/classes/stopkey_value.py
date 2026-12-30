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


a = Icon(4)
print(Icon.__hash__ is None, a.__hash__ is None)
