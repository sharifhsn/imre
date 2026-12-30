class Card:
    def __init__(self, label: str | None) -> None:
        self.label = label

    def pieces(self) -> list[str]:
        out = [self.label] if self.label else []
        out.extend(["tail"])
        return out


print(Card("x").pieces(), Card("").pieces(), Card(None).pieces())
