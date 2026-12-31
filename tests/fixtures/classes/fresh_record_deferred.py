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
    current: Frame = field(default_factory=Frame)
    slot: str = ""


def label() -> str:
    print("label")
    Frame.clean = 57
    return "label"


a = Cursor("a", slot=label())
Frame.clean = 28
b = Cursor("b")
a.current.start()
print(a.title, a.current.mode, a.current.stack)
print(b.title, b.current.mode, b.current.stack)
a.current.stop()
print(a.current.mode, a.current.stack, a.current is b.current)
