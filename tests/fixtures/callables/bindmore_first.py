class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, **settings: int) -> int:
        return len(settings) + self.n


def load() -> Keeper:
    print("target")
    return Keeper()


def emit(v: int) -> int:
    print("value",v)
    return v


a = Keeper()
try:
    print(load().observe(**{"self": emit(2), "other": emit(4)}))
except TypeError as e:
    print(str(e))
