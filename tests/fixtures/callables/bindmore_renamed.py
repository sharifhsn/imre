class Keeper:
    def __init__(self) -> None:
        self.n = 1

    def observe(receiver, **settings: int) -> int:
        return len(settings) + receiver.n


a = Keeper()
try:
    print(a.observe(**{'receiver': 1}))
except TypeError as e:
    print(str(e))
