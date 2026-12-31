class Key:
    def __init__(self, text: str) -> None:
        self.text = text


def make(s: str) -> Key:
    return Key(s)


def collect(items: list[str]) -> tuple[Key, ...]:
    return tuple(map(make, items))


for item in collect(["x", "y", "z"]):
    print(item.text)
