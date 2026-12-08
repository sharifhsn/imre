# `Vault` has the f04 disagreement, but `Refused` stops class collection first,
# so IMRE_CLASS_FACTS=check prints nothing for this program.
class Vault:
    def __init__(self, code: int) -> None:
        self.__code = code

    def check(self, guess: int) -> bool:
        return guess == self.__code


class Refused:
    def __init__(self, items: list[int]) -> None:
        for item in items:
            self.last = item


print(Vault(7).check(7))
