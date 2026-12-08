# The setter reads `fee` before __init__ assigns it. CPython raises AttributeError.
class Account:
    def __init__(self, opening: int) -> None:
        self.total = 0
        self.balance = opening
        self.fee = 2

    @property
    def balance(self) -> int:
        return self.total

    @balance.setter
    def balance(self, value: int) -> None:
        self.total = value + self.fee


try:
    a = Account(10)
    print("constructed", a.balance, a.total, a.fee)
except AttributeError:
    print("AttributeError")
