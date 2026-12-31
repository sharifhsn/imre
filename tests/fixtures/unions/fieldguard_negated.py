class Package:
    def __init__(self, label: str | bool, other: str | bool = False) -> None:
        self.label = label
        self.other = other


def show(entry: Package) -> None:
    value = entry.label if not isinstance(entry.label, bool) else "-"
    print(value + "!")


show(Package("Ω"))
show(Package(True))
show(Package(False, "x"))
