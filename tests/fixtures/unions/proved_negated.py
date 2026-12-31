class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label


def show(card: Card) -> list[str]:
    return [] if not card.label else [card.label]


print(show(Card("é")), show(Card("")), show(Card(None)))
