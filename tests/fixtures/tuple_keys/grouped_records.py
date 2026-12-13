from dataclasses import dataclass


@dataclass
class Row:
    key: tuple[str, int]
    data: list[int]
    label: str


def label(value: int) -> str:
    print(value)
    return str(value)


def eager() -> list[Row]:
    print("default")
    return []


def group() -> None:
    groups: dict[tuple[str, int], list[Row]] = {}
    for i in range(5):
        data = [i]
        row = Row(label=label(i), key=(label(i % 2), 1 << 75), data=data)
        old = groups.setdefault(row.key, [])
        old.append(row)
        data.append(i + 1)
        print(len(groups.setdefault(row.key, eager())))
    for key, rows in groups.items():
        print(key)
        for row in rows:
            print(row.label, row.data)


group()


def mutate_buckets() -> None:
    first = ("tag", 1 << 90)
    other = ("tag", 1 << 91)
    groups: dict[tuple[str, int], list[int]] = {}
    for i in range(9):
        if i == 1:
            groups[first] = [100]
        if i == 2:
            del groups[first]
        if i == 4:
            groups.clear()
            groups[other] = [200]
        if i == 6:
            groups = {other: [300]}
        # The final equal key can have different heap owners.
        key = ("tag", 1 << (82 + i)) if i == 8 else first
        bucket = groups.setdefault(key, [])
        bucket.append(i)
        print(groups[first] is bucket, bucket, len(groups))
    print(groups[other])


mutate_buckets()
