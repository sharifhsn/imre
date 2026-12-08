# A private field. Under IMRE_CLASS_FACTS=check ty's side loses `__code`.
class Vault:
    def __init__(self, code: int) -> None:
        self.__code = code
        self.tries = 0

    def check(self, guess: int) -> bool:
        self.tries = self.tries + 1
        return guess == self.__code


v = Vault(7)
print(v.check(1), v.check(7), v.tries)
