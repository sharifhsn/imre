"""str methods on an exact str.

Stage 4 dispatch benchmark (str_methods, variant: static); see notes/stage4-5-plan.md
section 7.2. Usage: str_methods_static.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys


N = int(sys.argv[1]) if len(sys.argv) > 1 else 2000000


def run(text: str, n: int) -> int:
    total = 0
    for _ in range(n):
        total += len(text.upper()) + len(text.replace("a", "bb"))
    return total


print(run("a small banana", N))
