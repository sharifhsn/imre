"""Float accumulation.

Stage 4 dispatch benchmark (float_loop, variant: static); see notes/stage4-5-plan.md
section 7.2. Usage: float_loop_static.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys


N = int(sys.argv[1]) if len(sys.argv) > 1 else 20000000


def run(start: float, n: int) -> float:
    total = start
    for i in range(n):
        total = total + 0.5
    return total


print(run(0.0, N))
