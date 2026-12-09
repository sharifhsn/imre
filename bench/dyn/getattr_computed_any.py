"""getattr with a name chosen at run time.

Stage 4 dispatch benchmark (getattr_computed, variant: any); see notes/stage4-5-plan.md
section 7.2. Usage: getattr_computed_any.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys
from typing import Any

N = int(sys.argv[1]) if len(sys.argv) > 1 else 5000000


class Record:
    a: int
    b: int
    c: int
    d: int

    def __init__(self) -> None:
        self.a = 1
        self.b = 2
        self.c = 3
        self.d = 4


def run(record: Any, names: list[str], n: int) -> int:
    total = 0
    for i in range(n):
        total += getattr(record, names[i % 4])
    return total


print(run(Record(), ["a", "b", "c", "d"], N))
