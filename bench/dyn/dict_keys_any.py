"""dict[Any, Any] with mixed int and str keys.

Stage 4 dispatch benchmark (dict_keys, variant: any); see notes/stage4-5-plan.md
section 7.2. Usage: dict_keys_any.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys
from typing import Any

N = int(sys.argv[1]) if len(sys.argv) > 1 else 2000000


def run(n: int) -> int:
    table: dict[Any, Any] = {}
    for i in range(500):
        table["k" + str(i)] = i
        table[i] = i
    total = 0
    for i in range(n):
        if i & 1:
            total += int(table["k" + str(i % 500)])
        else:
            total += int(table[i % 500])
    return total


print(run(N))
