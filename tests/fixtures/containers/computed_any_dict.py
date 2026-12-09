from json import dumps
from typing import Any


class Match:
    def __init__(self, path: str, encoding: str | None, chaos: float, sig: bool, rank: int) -> None:
        self.path = path
        self.encoding = encoding
        self.chaos = chaos
        self.sig = sig
        self.rank = rank

    def fields(self) -> dict[str, Any]:
        return {
            "path": self.path,
            "encoding": self.encoding,
            "chaos": self.chaos,
            "has_sig": self.sig,
            "rank": self.rank + 1,
            "kind": None,
            "tags": ["a", 1, None],
        }

    def to_json(self) -> str:
        return dumps(self.fields(), ensure_ascii=True, indent=4)


def summary(name: str, size: int | None) -> dict[str, Any]:
    return {"name": name.upper(), "size": size, "empty": size is None or size == 0}


match = Match("a.txt", None, 0.25, True, 2)
print(match.to_json())
print(dumps(Match("b.txt", "utf_8", 1.0, False, 0).fields()))
print(sorted(match.fields()), len(match.fields()))
print(dumps(summary("x", None)), dumps(summary("y", 3)))
first: dict[str, Any] = {"n": len(match.path), "path": match.path}
print(dumps(first), len(first))
