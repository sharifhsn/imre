from dataclasses import dataclass
from typing import NamedTuple


@dataclass(frozen=True)
class Region:
    label: str


class Site(NamedTuple):
    region: Region
    name: str


class Reader:
    ALIASES = {"e": "east"}

    def region(self, text: str) -> Region:
        return Region(self.ALIASES.get(text, text))

    def parse(self, text: str) -> Site | None:
        parts = text.split(":")
        try:
            region = self.region(parts[0])
            name = parts[1]
        except IndexError:
            print("invalid", text)
            return None
        return Site(region, name)


reader = Reader()
first = reader.parse("e:名")
for i in range(600):
    item = reader.parse("e:" + str(i))
    assert item is not None
    assert item.name == str(i)
for key in ("e:名", "bad", "bad", "e:名", "west:" + "x" * 70):
    item = reader.parse(key)
    if item is not None:
        print(item.region.label, item.name)
assert first is not None
print(first.region.label, first.name)
