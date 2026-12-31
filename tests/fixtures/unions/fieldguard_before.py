class Package:
    def __init__(self, label: str | bool, other: str | bool = False) -> None:
        self.label = label
        self.other = other


def show(entry: Package) -> None:
    print("before")
    value = entry.label if isinstance(entry.label, str) else "-"
    print(value + "!")


show(Package("Ω"))
show(Package(True))
show(Package(False, "x"))
