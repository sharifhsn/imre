class Money:
    def __init__(self, cents: int) -> None:
        self.cents = cents

    def __add__(self, other: object) -> "Money":
        print("Money.__add__")
        if isinstance(other, Money):
            return Money(self.cents + other.cents)
        if isinstance(other, int):
            return Money(self.cents + other)
        return NotImplemented

    def __radd__(self, other: object) -> "Money":
        print("Money.__radd__")
        if isinstance(other, int):
            return Money(other + self.cents)
        return NotImplemented


class Tip(Money):
    def __radd__(self, other: object) -> "Money":
        print("Tip.__radd__")
        if isinstance(other, Money):
            return Money(other.cents + self.cents + 1)
        if isinstance(other, int):
            return Money(other + self.cents + 1)
        return NotImplemented


class Wallet(Money):
    pass


def add(left: Money, right: Money) -> int:
    return (left + right).cents


def main() -> None:
    m = Money(100)
    t = Tip(10)
    w = Wallet(5)
    print((m + m).cents)
    print((5 + m).cents)
    print((m + 5).cents)
    # A subclass that overrides the reflected method goes first.
    print((m + t).cents)
    print((t + m).cents)
    # An inherited reflected method gives no priority.
    print((m + w).cents)
    print((w + w).cents)
    print(add(m, t), add(t, t), add(w, m))
    print((7 + t).cents)


main()
