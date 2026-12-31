from typing import Sequence


def transform(values: Sequence[int]) -> list[int]:
    print("count", len(values))
    values = [value * 2 for value in values if value > 0]
    values.append(77)
    return values


print(transform((-2, 4, 5)))
