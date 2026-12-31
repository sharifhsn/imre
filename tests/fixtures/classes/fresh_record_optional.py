from dataclasses import dataclass, field
from typing import ClassVar


class Frame:
    clean: ClassVar[int] = 1
    nested: ClassVar[int] = 2

    def __init__(self) -> None:
        self.mode = Frame.clean
        self.stack: list[int] = []

    def start(self) -> None:
        self.stack.append(self.mode)
        self.mode = Frame.nested

    def stop(self) -> None:
        self.mode = self.stack.pop()


@dataclass
class Cursor:
    title: str
    current: Frame | None = field(default_factory=Frame)


a = Cursor("a")
b = Cursor("b", None)
if a.current is not None:
    print(a.current.mode)
print(b.current is None)
