"""String conversion precedes default alignment, including nested widths."""


def show(text: str, width: int, number: int, ratio: float) -> None:
    print(f"|{text:6}|{text:6s}|{text:6.2}|{text:🌿^6}|")
    print(f"|{text:{width}}|{text!s:{width}}|{text!r:{width}}|")
    print(f"|{number:6}|{number!s:6}|{ratio:6}|{ratio!r:6}|")
    print(format(text, "6"), format(text, "6s"), format(text, "6.2"))
    print(format(text), format(number), format(ratio), format(True), format(b"abc"))
    print(format(text, str(width)), format(ratio, ".2f"))
    print(format(number, "6"), format(ratio, "6"), format(number, "9,"))
    print("|{:6}|{:>6}|{:^6}|".format(text, text, text))  # noqa: UP032
    print("|{:{}}|".format(text, width))
    print("|{0!s:{w}}|{0!r:{w}}|{1:{w}}|{1!s:{w}}|".format(text, number, w=width))
    print("|{:{w}.{p}f}|{:>{}}|".format(ratio, text, width, w=width, p=2))


show("𐀀é", 7, 386, 2.0)
show("e\u0301", 3, -12, -0.0)
show("abcdefgh", 1, 14321, 3.75)
show("", 4, 0, 0.25)


def note(n: int) -> int:
    print("value", n)
    return n


print("|{0:{1}}|{0!s:{1}}|".format(note(12), note(5), note(3)))  # noqa: F523
try:
    print("|{:{}}|".format("missing"))  # noqa: F524
except IndexError as error:
    print(str(error))
try:
    print("|{0:{}}|".format("mixed", 5))  # noqa: F523, F525
except ValueError as error:
    print(str(error))
try:
    print("|{:{bad}}|".format("missing"))  # noqa: F524
except KeyError as error:
    print(str(error))
try:
    print(format("abc", "d"))
except ValueError as error:
    print(str(error))
