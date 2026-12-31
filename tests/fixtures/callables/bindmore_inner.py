class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def update(self, **settings: int) -> int:
        return len(settings) + self.n


a = Keeper()
try:
    print(a.update(**{"self": 9}))
except TypeError as e:
    print(str(e))
