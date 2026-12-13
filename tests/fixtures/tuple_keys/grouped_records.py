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
