print("order start")
LIMIT = 3


def double(value: int) -> int:
    return value * 2


SCALED = double(LIMIT)
try:
    PARSED = int("12")
except (TypeError, ValueError):
    PARSED = 0
print("order before import", SCALED, PARSED)
from . import dep

print("order after import", dep.VALUE)
