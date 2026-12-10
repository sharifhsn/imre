"""Integer accumulation.

Stage 4 dispatch benchmark (int_loop, variant: static); see notes/stage4-5-plan.md
section 7.2. Usage: int_loop_static.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys


N = int(sys.argv[1]) if len(sys.argv) > 1 else 20000000


def run(start: int, n: int) -> int:
    total = start
    for i in range(n):
        total = total + (i & 3)
    return total


print(run(0, N))
