from dataclasses import dataclass, field
from limits import LENGTH as DEFAULT_LINE_LENGTH, COLUMN


LOCAL = 11


@dataclass
class Mode:
    length: int = DEFAULT_LINE_LENGTH
    column: int = field(default=COLUMN)
    padding: int = LOCAL


print(Mode())
print(Mode(7))
print(Mode(column=8))
print(Mode(9, 10, 12))
