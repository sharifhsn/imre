class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(self, **settings: int) -> int:
        return len(settings) + self.n


a = Keeper()
opts: dict[str, int] = {"self": 8}
try:
    print(a.observe(**{'self': 2}))
except TypeError as e:
    print(type(e).__name__, str(e))
