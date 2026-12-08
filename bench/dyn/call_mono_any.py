"""A method call in a loop on one receiver class.

Stage 4 dispatch benchmark (call_mono, variant: any); see notes/stage4-5-plan.md
section 7.2. Usage: call_mono_any.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys
from typing import Any

N = int(sys.argv[1]) if len(sys.argv) > 1 else 20000000


class Counter:
    step: int

    def __init__(self, step: int) -> None:
        self.step = step

    def bump(self, total: int) -> int:
        return total + self.step


def run(counter: Any, n: int) -> int:
    total = 0
    for _ in range(n):
        total = counter.bump(total)
    return total


print(run(Counter(3), N))
