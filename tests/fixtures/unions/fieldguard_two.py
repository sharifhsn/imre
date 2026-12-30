class Package:
    def __init__(self, label: str | bool, other: str | bool = False) -> None:
        self.label = label
        self.other = other


def show(entry: Package) -> None:
    value = entry.label if isinstance(entry.label, str) else "-"
    second = entry.other if isinstance(entry.other, str) else ""
    print(value + second)


show(Package("Ω"))
show(Package(True))
show(Package(False, "x"))
