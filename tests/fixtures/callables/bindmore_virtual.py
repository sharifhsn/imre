class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, **settings: int) -> int:
        return len(settings) + self.n


class Ribbon(Keeper):
    pass


def use(z: Keeper) -> int:
    return z.observe(**{'self': 3})


a = Ribbon()
try:
    print(use(a))
except TypeError as e:
    print(str(e))
