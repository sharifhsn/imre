import library
from library import BLUE, TITLE as label

EMPTY, LIGHT, DARK = 0, 1, 2
STATUS, FACTOR, READY = "active", 0.5, False
marks = {EMPTY: ".", LIGHT: "○", DARK: "●"}


def display(EMPTY: int) -> None:
    print(EMPTY, LIGHT, DARK)
    print(STATUS, FACTOR, READY)
    print(library.GREEN, BLUE, label, library.SIZE, library.ENABLED)


def indices() -> None:
    print(marks[EMPTY], marks[LIGHT], marks[DARK])


display(100)
indices()
print(library.read())
