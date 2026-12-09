class Match:
    def __init__(self, path: str, encoding: str | None, aliases: list[str]) -> None:
        self.path: str = path
        self.encoding: str | None = encoding
        self.aliases: list[str] = aliases

    @property
    def __dict__(self) -> dict[str, str]:  # type: ignore
        return {
            "path": self.path,
            "encoding": self.encoding or "",
            "aliases": ", ".join(self.aliases),
        }

    def describe(self) -> str:
        return "; ".join(key + "=" + value for key, value in self.__dict__.items())


class Named(Match):
    @property
    def __dict__(self) -> dict[str, str]:  # type: ignore
        return {"name": self.path.upper()}


def keys(match: Match) -> list[str]:
    return sorted(match.__dict__)


match = Match("a.txt", None, ["x", "y"])
print(match.describe())
print(keys(match), match.__dict__["aliases"], len(match.__dict__))
named = Named("b.txt", "utf_8", [])
print(named.describe(), keys(named))
match.path = "c.txt"
print(match.__dict__["path"], match.__dict__ == match.__dict__, match.__dict__ is match.__dict__)
