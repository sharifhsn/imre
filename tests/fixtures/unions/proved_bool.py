class Card:
    def __init__(self, label: bool | None) -> None:
        self.label = label


def show(card: Card) -> list[bool]:
    return [card.label] if card.label else []


print(show(Card(True)), show(Card(False)), show(Card(None)))
