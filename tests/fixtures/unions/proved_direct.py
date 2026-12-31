class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label


def show(card: Card) -> str:
    return card.label if card.label else "off"


print(show(Card("é")), show(Card("")), show(Card(None)))
