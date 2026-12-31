from __future__ import annotations


class Entry:
    def __init__(self, value: float) -> None:
        self.value = value

    def weight(self) -> float:
        return self.value


class Store:
    def __init__(self, rows: list[Entry | None]) -> None:
        self.rows = rows

    def best(self):
        weight = -1
        result = None
        for row in self.rows:
            if row and row.weight() > weight:
                result = row
                weight = row.weight()
        print(weight)
        return result


def last(rows: list[Entry | None]):
    index = 0
    selected = None
    for row in rows:
        if row:
            index, selected = index + 1, row
    print(index)
    return selected


def check(rows: list[Entry | None]) -> None:
    item = Store(rows).best()
    final = last(rows)
    if item is None or final is None:
        print("missing")
    else:
        print(item.value, final.value, item is final)


check([])
check([None, None])
check([Entry(0.75), None, Entry(0.25)])
check([Entry(-3.0), Entry(2.0), None])
