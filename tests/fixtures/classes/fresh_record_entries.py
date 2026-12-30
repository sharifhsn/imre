from dataclasses import dataclass, field
from typing import ClassVar


class Frame:
    clean: ClassVar[int] = 1
    nested: ClassVar[int] = 2

    def __init__(self) -> None:
        self.mode = Frame.clean
        self.m: dict[str, int] = {}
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


a = Cursor("a")
b = Cursor("b")
a.current.start()
print(a.title, a.current.mode, a.current.stack)
print(b.title, b.current.mode, b.current.stack)
a.current.stop()
print(a.current.mode, a.current.stack, a.current is b.current)
a.current.m["cached"] = 43
print(len(a.current.m), a.current.m["cached"], len(b.current.m))
