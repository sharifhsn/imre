class Match:
    def __init__(self, name: str) -> None:
        self._name: str = name

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Match):
            if isinstance(other, str):
                return other == self._name
            return False
        return self._name == other._name

    def add(self, other: "Match") -> str:
        if other == self:
            return "Unable to add instance <{}> as a submatch".format(other.__class__)
        return "added {} to {}".format(other.__class__.__name__, self.__class__.__name__)

    def kind(self) -> str:
        return self.__class__.__name__


class Sub(Match):
    pass


class Other:
    pass


def show(item: Match) -> str:
    return str(item.__class__) + " " + repr(item.__class__) + f" {item.__class__}"


def names(item: Match) -> str:
    kind = item.__class__
    return f"{kind.__name__} {kind.__qualname__} {item.__class__.__module__}"


def exact(item: Match) -> str:
    if item.__class__ is Match:
        return "Match"
    if item.__class__ == Sub:
        return "Sub"
    return "?"


first, second = Match("a"), Sub("b")
print(show(first))
print(show(second))
print(names(first), names(second))
print(exact(first), exact(second), first.kind(), second.kind())
print(first.add(Match("a")), "|", first.add(second), "|", second.add(first))
print(first.__class__ is not Sub, second.__class__ != Match, type(second) == Sub, type(first) != Match)
print(str(Other().__class__), Other().__class__.__name__)
