class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, **settings: int) -> int:
        return len(settings) + self.n


def emit(v: int) -> int:
    print("entry", v)
    return v


a = Keeper()
try:
    print(a.observe(**{"self": emit(1), "x": emit(2)}))
except TypeError as e:
    print(str(e))
