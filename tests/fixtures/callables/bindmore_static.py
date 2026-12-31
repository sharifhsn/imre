class Keeper:
    def __init__(self) -> None:
        self.n = 1

    @staticmethod
    def observe( **settings: int) -> int:
        return len(settings) + 1


a = Keeper()
try:
    print(a.observe(**{"self": 9}))
except TypeError as e:
    print(str(e))
