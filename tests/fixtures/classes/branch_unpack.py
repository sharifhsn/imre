"""Check constructor targets, nested branches and observable evaluation order."""


def open_pair(name: str) -> tuple[int, bool]:
    print("opening", name)
    return 42, False


class Handle:
    name: str
    number: int | None
    owned: bool

    def __init__(self, name: str, probe: bool) -> None:
        self.name = name
        if self.name == "-":
            self.number, self.owned = open_pair(name)
        else:
            if probe:
                print("checking", self.name)
            self.number = None
            self.owned = True


for path in ["-", "x", "y"]:
    file = Handle(path, path != "y")
    print(file.name, file.number, file.owned)
