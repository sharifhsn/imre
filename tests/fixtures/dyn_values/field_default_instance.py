class Retry:
    def __init__(self, total: int) -> None:
        self.total = total

    def __repr__(self) -> str:
        return "Retry(" + str(self.total) + ")"


DEFAULT = Retry(3)


class Manager:
    def __init__(self, retries: Retry | None = None) -> None:
        self.retries = retries if retries is not None else DEFAULT
        self.pools = 0


first = Manager()
second = Manager(Retry(7))
print(first.retries.total, second.retries.total)
print(first.retries, second.retries)
print(first.retries is DEFAULT, second.retries is DEFAULT)
second.retries = DEFAULT
print(second.retries.total)
