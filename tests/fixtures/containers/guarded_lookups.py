from collections import OrderedDict, defaultdict


def take_rows() -> None:
    rows: dict[str, list[int] | None] = {"none": None, "雪": [1 << 90]}
    alias = rows
    for key in ["missing", "none", "雪", "雪"]:
        if key in rows:
            row = rows[key]
            del alias[key]
            if row is None:
                print("present None")
            else:
                print(row[0])
        else:
            print("absent", key)


def take_text(d: dict[int, str], key: int) -> None:
    value = "unchanged"
    if key in d:
        value = d[key]
        d.clear()
    print(value)


def lookup_group(d: dict[str, list[int]], key: str) -> None:
    if key in d:
        group = d[key]
        print(group)


def add(d: dict[str, float], key: str, initial: float, amount: float) -> None:
    if key not in d:
        d[key] = initial
    d[key] += amount
    if key in d:
        value = d[key]
        print(value)


def replace(d: dict[str, float], key: str) -> float:
    print(d.pop(key))
    d["other"] = 10.0
    d[key] = 99.0
    return 1.5


def effects(key: str) -> None:
    d: dict[str, float] = {}
    alias = d
    try:
        if key not in d:
            d[key] = 0.0
        d[key] += alias["missing"]
    except KeyError:
        print(list(alias), alias[key])

    d.clear()
    if key not in d:
        d[key] = 2.0
    d[key] += replace(alias, key)
    print(list(d), d[key])

    if key in d:
        alias[key] = 3.0
        value = d[key]
        print(value)


def iteration(width: int) -> None:
    values = {"a": "雪" * width, "b": "😀" * width}
    other = {"b": "second map"}
    saved: list[str] = []
    for key in values:
        saved.append(values[key])
        print(key, values[key])

    alias = values
    for key in values:
        alias[key] = "updated " + key
        print(values[key])
    for key in values:
        key = "b"
        print(values[key])
    for key in values:
        print(values[key])
        values = other  # The iterator still pulls keys from the original map.
    alias.clear()
    print(saved)


take_rows()
take_text({1 << 80: "雪" * 25}, 1 << 80)
take_text({}, 0)
totals: dict[str, float] = {}
add(totals, "a", -0.0, -0.0)
add(totals, "b", 0.0, -0.0)
add(totals, "a", float("nan"), 2.5)
add(totals, "c", float("inf"), float("-inf"))
print(list(totals))
effects("first")
iteration(16)

groups: defaultdict[str, list[int]] = defaultdict(list)
lookup_group(groups, "missing")
print(len(groups))

ordered = OrderedDict(a=1.0, b=2.0)
try:
    for key in ordered:
        add(ordered, "c", 0.0, 1.0)
except RuntimeError as error:
    print(error)
