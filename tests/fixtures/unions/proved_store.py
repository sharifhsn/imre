class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label


def show(card: Card) -> list[str]:
    pieces = [card.label] if card.label else []
    pieces.extend(["."])
    return pieces


print(show(Card("é")), show(Card("")), show(Card(None)))
