"""Read an int field and sum it.

Stage 4 dispatch benchmark (field_read, variant: static); see notes/stage4-5-plan.md
section 7.2. Usage: field_read_static.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys


N = int(sys.argv[1]) if len(sys.argv) > 1 else 20000000


class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value


class Wide:
    pad: int
    value: int

    def __init__(self, value: int) -> None:
        self.pad = 0
        self.value = value


def run(cell: Cell, n: int) -> int:
    total = 0
    for _ in range(n):
        total += cell.value
    return total


print(run(Cell(3), N))
