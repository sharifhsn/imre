class Flag:
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        if self.n == 13:
            raise RuntimeError("unexpected")
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


class Icon(Flag):
    def __eq__(self, other: object) -> bool:
        return True


def read(item: Flag) -> None:
    try:
        print(hash(item))
    except TypeError as exc:
        print(str(exc))


read(Flag(-1))
read(Icon(13))
read(Flag(7))
