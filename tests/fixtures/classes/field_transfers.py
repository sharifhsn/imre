"""Resupply an owned right hand side or alias a field while replacing it."""


class Parcel:
    def __init__(self, amount: int, text: str):
        self.amount = amount
        self.text = text


def accumulate(box: Parcel, addition: int) -> None:
    box.amount = box.amount + addition
    box.text = box.text + "!"


def run() -> None:
    a = Parcel(1 << 104, "a" * 40)
    b = Parcel(0, "b" * 80)
    a.amount = a.amount
    b.amount = a.amount
    a.text = b.text
    first = a.text
    second = a.amount
    for index in range(25):
        accumulate(a, -(1 << (92 + index)))
    print(a.text, b.text, first)
    print(a.amount, b.amount, second)
    items = [a, b]
    try:
        items[4].text = "unused" + a.text
    except IndexError:
        print("unchanged", a.text)
    b.text = a.text
    a.text = "replaced"
    print(b.text)


run()
