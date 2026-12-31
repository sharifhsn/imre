class Card:
    def __init__(self, label: str | bytes) -> None:
        self.label = label


def show(card: Card) -> list[str]:
    return [card.label] if isinstance(card.label, str) else []


print(show(Card("é")), show(Card("")), show(Card(b"u")))
