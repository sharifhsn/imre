"""Append and index on list[Any].

Stage 4 dispatch benchmark (list, variant: any); see notes/stage4-5-plan.md
section 7.2. Usage: list_any.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys
from typing import Any

N = int(sys.argv[1]) if len(sys.argv) > 1 else 5000000


def run(n: int) -> int:
    values: list[Any] = []
    for i in range(n):
        values.append(i)
    total = 0
    for i in range(n):
        total += int(values[i])
    return total


print(run(N))
