class Sample:
    def __init__(self, value: float) -> None:
        self.value = value

    def update(self) -> None:
        self.value += 1.5


def total(values: list[Sample]) -> float:
    result = 0.0
    for point in values[1:]:
        point.update()
        result += point.value
    for item in values[5:]:
        result += item.value
    return result


def snapshot(values: list[Sample], alias: list[Sample]) -> int:
    count = 0
    for point in values[1:]:
        alias.append(point)
        count += 1
    return count


def indexed(values: list[Sample]) -> float:
    result = 0.0
    for i, point in enumerate(values[1:]):
        result += i * point.value
    return result


for n in [0, 1, 2, 5, 8]:
    items = [Sample(float(i)) for i in range(n)]
    print(total(items), indexed(items), snapshot(items, items), len(items))
