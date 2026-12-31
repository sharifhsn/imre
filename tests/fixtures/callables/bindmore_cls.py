class Keeper:
    def __init__(self) -> None:
        self.n = 1

    @classmethod
    def observe(cls, **settings: int) -> int:
        return len(settings) + 1


a = Keeper()
try:
    print(a.observe(**{"cls": 9}))
except TypeError as e:
    print(str(e))
