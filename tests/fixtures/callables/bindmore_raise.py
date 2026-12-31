class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, **settings: int) -> int:
        return len(settings) + self.n


def emit() -> int:
    print("value")
    raise TypeError("before binding")


a = Keeper()
try:
    print(a.observe(**{"self": 1, "more": emit()}))
except TypeError as e:
    print(str(e))
