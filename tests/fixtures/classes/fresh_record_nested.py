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


@dataclass
class Session:
    c: Frame = field(default_factory=Frame)
    d: Frame = field(default_factory=Frame)


@dataclass
class Document:
    session: Session = field(default_factory=Session)


p = Document()
q = Document()
p.session.c.start()
print(p.session.c.stack, q.session.c.stack, p.session.d.stack)
