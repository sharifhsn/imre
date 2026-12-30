class Card:
    def __init__(self, label: bytes | None) -> None:
        self.label = label


def show(card: Card) -> list[bytes]:
    return [card.label] if card.label else []


print(show(Card(b"x")), show(Card(b"")), show(Card(None)))
