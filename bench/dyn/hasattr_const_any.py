"""hasattr with a constant name over mixed instances.

Stage 4 dispatch benchmark (hasattr_const, variant: any); see notes/stage4-5-plan.md
section 7.2. Usage: hasattr_const_any.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys
from typing import Any

N = int(sys.argv[1]) if len(sys.argv) > 1 else 20000000


class WithMethod:
    def m(self) -> int:
        return 1


class WithField:
    m: int

    def __init__(self) -> None:
        self.m = 2


class Without:
    other: int

    def __init__(self) -> None:
        self.other = 3


def run(values: list[Any], n: int) -> int:
    found = 0
    for i in range(n):
        if hasattr(values[i % 3], "m"):
            found += 1
    return found


print(run([WithMethod(), WithField(), Without()], N))
