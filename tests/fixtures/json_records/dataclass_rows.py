import json
from dataclasses import asdict, dataclass
from enum import StrEnum
from io import StringIO


class Kind(StrEnum):
    EMPTY = ""
    FULL = "東京"


@dataclass
class Item:
    count: int
    name: str | None = None


def item(i: int) -> Item:
    print("item", i)
    return Item(i, "a" if i else None)


def report(kind: Kind | None) -> str:
    rows = {}
    for i in range(3):
        rows[str(i % 2)] = {
            "item": asdict(item(i)),
            "kind": kind,
            "big": 1 << 65,
        }
    return json.dumps(rows, indent=2)


print(report(Kind.FULL))
print(report(Kind.EMPTY))
print(report(None))
record = Item(1)
snapshot = asdict(record)
record.count = 9
print(json.dumps(snapshot))
print(json.dumps({"kind": Kind.FULL, "item": asdict(record)}))


@dataclass
class Sample:
    value: float | None
    valid: bool | None
    tag: int | None


def snapshots(sample: Sample) -> str:
    rows = {}
    for i in range(2):
        rows[str(i)] = {"東京": asdict(sample), "": "\0", "a": None}
        sample.tag = 1 << 90
        sample.valid = False
        sample.value = -0.0
    return json.dumps(rows, sort_keys=True, ensure_ascii=False, separators=(",", ":"))


print(snapshots(Sample(None, None, None)))


def partial_output() -> None:
    rows = {}
    rows["x"] = {"item": asdict(Sample(float("nan"), True, 7))}
    stream = StringIO()
    try:
        json.dump(rows, stream, allow_nan=False, sort_keys=True)
    except ValueError:
        print(stream.getvalue())


partial_output()
