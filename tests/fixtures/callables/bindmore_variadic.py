class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, *tail: int, **settings: int) -> int:
        return len(settings) + self.n


a = Keeper()
try:
    print(a.observe(**{"self": 3}))
except TypeError as e:
    print(str(e))
