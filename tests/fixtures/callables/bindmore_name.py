class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, **settings: int) -> int:
        return len(settings) + self.n


a = Keeper()
try:
    print(a.observe(**{"observe": 3}))
except TypeError as e:
    print(str(e))
