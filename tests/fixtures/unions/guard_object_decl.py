class Ticket:
    value: int

    def __init__(owner, count: int) -> None:
        owner.value = count


def read(it: object) -> int:
    if isinstance(it, Ticket):
        return it.value
    return -1


t = Ticket(41)
print(read(t), read(3), read(None))
t.value += 1
print(read(t))
