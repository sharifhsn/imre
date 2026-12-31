class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, **settings: int) -> int:
        return len(settings) + self.n


class Ribbon(Keeper):
    def observe(self, **settings: int) -> int:
        return 99


a = Ribbon()
try:
    print(a.observe(**{'self': 3}))
except TypeError as e:
    print(str(e))
