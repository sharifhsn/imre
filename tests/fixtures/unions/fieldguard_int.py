class Package:
    def __init__(self, label: str | int, other: str | int = 0) -> None:
        self.label = label
        self.other = other


def show(entry: Package) -> None:
    value = entry.label if isinstance(entry.label, int) else -1
    print(value + 1)


show(Package(93))
show(Package("Ω"))
