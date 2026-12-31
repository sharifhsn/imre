"""Recursive table references retain a statically typed list and tuple layout."""

from typing import Union

Table = list[tuple[dict[int, Union[int, tuple[int, "Table", int]]], bool]]


def connect(table: Table, destination: Table, label: int):
    cells: dict[int, Union[int, tuple[int, Table, int]]] = {}
    cells[1] = label
    cells[2] = (label, destination, 7)
    table.append((cells, True))


def walk(table: Table, key: int) -> int:
    step = table[0][0][key]
    if isinstance(step, int):
        return step
    number, target, index = step
    return number + len(target) + index


def visit():
    first: Table = []
    second: Table = []
    connect(first, second, 11)
    connect(second, first, 21)
    print(walk(first, 1), walk(first, 2), walk(second, 2))
    held = first
    for i in range(300):
        first = []
        connect(first, first, i)
    print(walk(held, 2), walk(first, 1))


visit()
