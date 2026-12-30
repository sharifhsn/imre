class Record:
    tag: int
    payload: int

    def __init__(self, n: int):
        self.tag = n
        self.finish()

    def finish(self) -> None:
        print(self.payload)


try:
    first = Record(8)
except AttributeError as exc:
    print(str(exc))
