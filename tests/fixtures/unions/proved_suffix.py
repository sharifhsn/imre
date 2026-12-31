class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label


def clear(card: Card) -> str:
    card.label = None
    return "clear"


def show(card: Card) -> list[str]:
    return [card.label, clear(card)] if card.label else []


print(show(Card("é")), show(Card("")), show(Card(None)))
