"""Counter updates with a visible loop target and a partial final cycle."""

balance = 0


def credit(amount: int) -> None:
    global balance
    balance += amount


def pay(n: int) -> None:
    global balance
    balance = 1 << 96
    index = -5
    for index in range(n):
        credit(index % 13)
    print(balance, index)
    for index in range(n):
        balance -= index % 3
    print(balance, index)


def series(n: int) -> int:
    total = 0
    for i in range(n):
        total += i
    for i in range(n):
        total -= i % 4611686018427387877
    return total


def interactive(n: int) -> None:
    global balance
    balance = -8
    for i in range(n):
        credit(i % 5)
        print(i, balance)


for count in [-3, 0, 1, 12, 13, 14, 26, 46, 119]:
    pay(count)
    print(series(count))

interactive(7)
