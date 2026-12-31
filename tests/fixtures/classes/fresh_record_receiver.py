from dataclasses import dataclass, field
from typing import ClassVar


class Frame:
    clean: ClassVar[int] = 1
    nested: ClassVar[int] = 2

    def __init__(obj, /) -> None:
        obj.mode = Frame.clean
        obj.stack: list[int] = []

    def start(obj) -> None:
        obj.stack.append(obj.mode)
        obj.mode = Frame.nested

    def stop(obj) -> None:
        obj.mode = obj.stack.pop()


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
