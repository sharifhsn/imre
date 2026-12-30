import sys
from typing import IO


class Record:
    tag: int
    payload: IO[str]

    def __init__(self, n: int):
        self.tag = n


first = Record(8)
second = Record(2)
print(first.tag, hasattr(first, "payload"), hasattr(second, "payload"))
try:
    print(first.payload.closed)
except AttributeError as exc:
    print(str(exc))
first.payload = sys.stdout
print(first.payload.closed, hasattr(first, "payload"), hasattr(second, "payload"))
