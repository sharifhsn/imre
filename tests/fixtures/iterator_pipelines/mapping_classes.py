from collections import Counter, OrderedDict, defaultdict
from typing import Any


def show(value: Any) -> None:
    cls = type(value)
    print(cls, cls.__name__, cls.__qualname__, cls.__module__)


data: dict[str, int] = {"a": 3}
counts: Counter[str] = Counter(["x", "x", "y"])
order: OrderedDict[str, int] = OrderedDict()
order["one"] = 1
groups: defaultdict[str, list[int]] = defaultdict(list)
groups["new"].append(42)
show(data)
show(counts)
show(order)
show(groups)
show({1, 2})
