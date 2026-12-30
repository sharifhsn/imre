"""A missing stream method performs its descriptor lookup before arguments."""

import io
from typing import Any


class Lazy:
    def __init__(self, data: bytes):
        self.stream = io.BytesIO(data)
        self.calls = 0
        self.disabled = False

    def __getattr__(self, name: str) -> Any:
        return getattr(self.open(), name)

    def open(self) -> io.BytesIO:
        self.calls += 1
        print("open", self.calls)
        if self.disabled:
            raise ValueError("blocked")
        return self.stream

    def isatty(self) -> bool:
        return True


def amount() -> int:
    print("argument")
    return 2


file = Lazy(b"abcdef")
print(file.isatty(), file.calls)
print(file.read(amount()))
print(file.closed, file.calls)
print(file.read(amount()), file.tell())
file.disabled = True
try:
    file.read(amount())
except ValueError as error:
    print(error)
print(file.calls)
file.disabled = False
file.close()
print(file.closed)
