from collections import defaultdict


def record(label: str) -> str:
    print(label)
    return label


first = record("before")
base = ("a",)
prefixed = ("b",) + base
extended = prefixed + ("c",)
flags = defaultdict(bool, {"key": True})
last = record("after")
