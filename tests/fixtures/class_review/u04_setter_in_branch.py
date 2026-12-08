# The same through the new branch rule: both branches "assign" the property.
class Account:
    def __init__(self, opening: int, bonus: bool) -> None:
        self.total = 0
        if bonus:
            self.balance = opening + 5
        else:
            self.balance = opening
        self.fee = 2

    @property
    def balance(self) -> int:
        return self.total

    @balance.setter
    def balance(self, value: int) -> None:
        self.total = value + self.fee


for bonus in [True, False]:
    try:
        a = Account(10, bonus)
        print("constructed", a.balance, a.total, a.fee)
    except AttributeError:
        print("AttributeError")
