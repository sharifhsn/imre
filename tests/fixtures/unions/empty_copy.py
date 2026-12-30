from collections import deque
from typing import Sequence


def remaining(values: Sequence[str], discard: bool) -> list[str]:
    values = deque(values)
    alias = values
    if discard:
        values = []
    print(list(alias))
    return list(values)


for drop in [True, False]:
    print(remaining(("one", "two"), drop))
    print(remaining(["three"], drop))
