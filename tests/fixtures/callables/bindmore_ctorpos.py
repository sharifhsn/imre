class Keeper:
    def __init__(self, /, **options: int) -> None:
        self.n = len(options)



try:
    print(Keeper(**{"self": 1}).n)
except TypeError as e:
    print(str(e))
