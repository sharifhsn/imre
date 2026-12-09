"""dict[str, int] with string keys.

Stage 4 dispatch benchmark (dict_keys, variant: str_int); see notes/stage4-5-plan.md
section 7.2. Usage: dict_keys_str_int.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys


N = int(sys.argv[1]) if len(sys.argv) > 1 else 2000000


def run(n: int) -> int:
    table: dict[str, int] = {}
    for i in range(1000):
        table["k" + str(i)] = i
    total = 0
    for i in range(n):
        total += table["k" + str(i % 1000)]
    return total


print(run(N))
