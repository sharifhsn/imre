class Tagged(Exception):
    pass


class StopIteration(Tagged):
    pass


class Detail(StopIteration):
    pass


class Cursor:
    def __init__(self, n: int):
        self.storage = n

    def __iter__(self) -> "Cursor":
        return self

    def __next__(self) -> int:
        raise StopIteration("unrelated")


try:
    print(next(Cursor(1), 10))
except Tagged as exc:
    print("custom", str(exc))
