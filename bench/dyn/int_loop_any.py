"""Integer accumulation where the accumulator is Any.

Stage 4 dispatch benchmark (int_loop, variant: any); see notes/stage4-5-plan.md
section 7.2. Usage: int_loop_any.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys
from typing import Any

N = int(sys.argv[1]) if len(sys.argv) > 1 else 20000000


def run(start: Any, n: int) -> Any:
    total = start
    for i in range(n):
        total = total + (i & 3)
    return total


print(run(0, N))
