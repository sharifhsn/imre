class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, **settings: int) -> int:
        return len(settings) + self.n


a = Keeper()
try:
    print(a.observe(**{"self": 1, "self": 2}))
except TypeError as e:
    print(str(e))
