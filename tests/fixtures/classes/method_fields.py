EMPTY, ACTIVE = 0, 9


class Piece:
    def __init__(self, start: int) -> None:
        self.start = start

    def reset(self, stop: bool) -> None:
        self.used = False
        if stop:
            raise ValueError("early")
        self.color = EMPTY
        self.last = -2
        self.label = "off"

    def move(self, number: int) -> None:
        self.color = number
        self.last += 1
        self.used = True
        self.label = "active"


def replace(piece: Piece) -> int:
    piece.last = 50
    piece.used = False
    return 4


def check() -> None:
    piece = Piece(5)
    alias = piece
    print(hasattr(alias, "color"), getattr(alias, "label", "missing"))
    try:
        piece.reset(True)
    except ValueError:
        print(piece.used, hasattr(alias, "color"))
    try:
        print(piece.color)
    except AttributeError as error:
        print(str(error))
    alias.reset(False)
    print(piece.used, piece.color, piece.last, piece.label)
    piece.move(ACTIVE)
    print(alias.used, alias.color, alias.last, alias.label)
    piece.last += replace(alias)
    print(piece.last, alias.used)
    del piece.label
    print(hasattr(alias, "label"), getattr(alias, "label", "missing"))
    second = Piece(7)
    try:
        second.last += replace(second)
    except AttributeError:
        print(hasattr(second, "used"), hasattr(alias, "used"))


check()
