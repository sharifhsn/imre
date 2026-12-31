"""Borrow a wide integer only until an exact field operation has consumed it."""


class Table:
    def __init__(self, values: list[int]) -> None:
        self.values = values

    def reset(self) -> None:
        self.pos = 0

    def select(self, pos: int) -> None:
        self.pos = pos


class State:
    def __init__(self, value: int) -> None:
        self.value = value

    def combine(self, table: Table, at: int) -> None:
        self.value ^= table.values[table.pos]
        self.value ^= table.values[at]

    def replace(self, table: Table) -> int:
        self.value = 0
        return table.values.pop()

    def change(self, table: Table) -> None:
        self.value += self.replace(table)


def run(bits: int) -> None:
    initial = 1 << bits
    table = Table([initial + 7, -(initial + 1)])
    state = State(initial)
    try:
        state.combine(table, 0)
    except AttributeError:
        print("missing", state.value)
    table.reset()
    try:
        state.combine(table, 2)
    except IndexError:
        print("second", state.value)
    state.combine(table, -1)
    print(state.value)
    table.select(-3)
    try:
        state.combine(table, 1)
    except IndexError:
        print("first", state.value)
    state.change(table)
    print(state.value, table.values)


run(3)
run(62)
run(120)
