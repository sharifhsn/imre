"""str methods on an Any holding a str.

Stage 4 dispatch benchmark (str_methods, variant: any); see notes/stage4-5-plan.md
section 7.2. Usage: str_methods_any.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys
from typing import Any

N = int(sys.argv[1]) if len(sys.argv) > 1 else 2000000


def run(text: Any, n: int) -> int:
    total = 0
    for _ in range(n):
        total += len(text.upper()) + len(text.replace("a", "bb"))
    return total


print(run("a small banana", N))
