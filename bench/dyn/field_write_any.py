"""Store an int field.

Stage 4 dispatch benchmark (field_write, variant: any); see notes/stage4-5-plan.md
section 7.2. Usage: field_write_any.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys
from typing import Any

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


def run(cell: Any, n: int) -> None:
    for i in range(n):
        cell.value = i


cell = Cell(0)
run(cell, N)
print(cell.value)
