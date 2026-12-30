class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label


def show(card: Card) -> tuple[str, int]:
    return (card.label, 3) if card.label else ("x", 1)


print(show(Card("é")), show(Card("")), show(Card(None)))
