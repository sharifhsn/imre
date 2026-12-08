class Shelf:
    def __init__(self) -> None:
        self.names: list[str] = []
        self.counts: dict[str, int] = {}

    def __setitem__(self, name: str, count: int) -> None:
        if name not in self.counts:
            self.names.append(name)
        self.counts[name] = count

    def __getitem__(self, name: str) -> int:
        return self.counts[name]

    def __delitem__(self, name: str) -> None:
        print("deleting", name)
        del self.counts[name]
        self.names = [kept for kept in self.names if kept != name]

    def __contains__(self, name: object) -> bool:
        return isinstance(name, str) and name in self.counts

    def __len__(self) -> int:
        return len(self.names)


def main() -> None:
    shelf = Shelf()
    shelf["nails"] = 100
    shelf["screws"] = 40
    shelf["nails"] = 90
    print(len(shelf), shelf["nails"], shelf["screws"])
    print("nails" in shelf, "bolts" in shelf, 3 in shelf)
    del shelf["nails"]
    print(len(shelf), "nails" in shelf, shelf.names)
    try:
        del shelf["bolts"]
    except KeyError as error:
        print("KeyError:", error)
    if shelf:
        print("not empty")
    del shelf["screws"]
    if not shelf:
        print("empty")


main()
