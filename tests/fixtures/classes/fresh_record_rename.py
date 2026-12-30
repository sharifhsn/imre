from dataclasses import dataclass, field
from typing import ClassVar


class SlotStack:
    clean: ClassVar[int] = 1
    nested: ClassVar[int] = 2

    def __init__(actor) -> None:
        actor.mode = SlotStack.clean
        actor.stack: list[int] = []

    def start(actor) -> None:
        actor.stack.append(actor.mode)
        actor.mode = SlotStack.nested

    def stop(actor) -> None:
        actor.mode = actor.stack.pop()


@dataclass
class Indexer:
    title: str
    trace: SlotStack = field(default_factory=SlotStack)


a = Indexer("a")
b = Indexer("b")
a.trace.start()
print(a.title, a.trace.mode, a.trace.stack)
print(b.title, b.trace.mode, b.trace.stack)
a.trace.stop()
print(a.trace.mode, a.trace.stack, a.trace is b.trace)
