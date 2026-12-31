"""List storage lifetime is stricter than element lifetime."""


class Row:
    def __init__(self, value: int) -> None:
        self.value = value

    def advance(self) -> int:
        self.value += 1
        return self.value


class Table:
    def __init__(self, rows: list[Row]) -> None:
        self.rows = rows

    def total(self) -> int:
        result = 0
        for row in self.rows:
            result += row.advance()
        return result

    def grow(self, row: Row) -> None:
        if len(self.rows) < 17:
            self.rows.append(row)

    def consume(self) -> int:
        count = 0
        for row in self.rows:
            self.grow(row)
            count += row.value
        return count


for size in [0, 1, 3, 4, 9, 20]:
    table = Table([Row(i) for i in range(size)])
    print(table.total(), table.consume(), len(table.rows), table.total())
