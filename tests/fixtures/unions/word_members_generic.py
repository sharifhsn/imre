# What every member answers alike, the word answers itself: length, truth,
# equality and the name of its type need no switch.
def show(value: str | bytes | bytearray) -> None:
    print(len(value), bool(value), value == b"ab", value == "ab")
    print(type(value).__name__)


show("ab")
show(b"ab")
show(bytearray(b"ab"))
show(bytearray())
