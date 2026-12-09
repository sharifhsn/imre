import sys
from typing import TYPE_CHECKING

print("body begins")
TOTAL = 0
for item in [1, 2, 3]:
    TOTAL += item
print("total", TOTAL)


def first_value() -> int:
    # Defined before the import that binds `first`, called only after it.
    return first.VALUE


import first

print("first value", first_value())
from second_mod import greet

print(greet("body"))
if len(sys.argv) > 5:
    import never_started

    print("mode", never_started.NAME)
else:
    import second

    print("mode", second.NAME)
count = 0
while count < 2:
    import counted

    count += 1
    print("loop", count, counted.TIMES)
try:
    import guarded

    print("guarded", guarded.VALUE)
finally:
    print("after guarded")
if TYPE_CHECKING:
    from collections.abc import Sequence
if sys.version_info < (3, 0):
    import also_not_a_module


def later() -> int:
    return first.bump(counted.TIMES)


def shown() -> str:
    return greet(second.NAME)
