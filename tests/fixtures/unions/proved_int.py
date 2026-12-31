class Card:
    def __init__(self, label: int | None) -> None:
        self.label = label


def show(card: Card) -> list[int]:
    return [card.label] if card.label else []


print(show(Card(8)), show(Card(0)), show(Card(-3)), show(Card(None)))
