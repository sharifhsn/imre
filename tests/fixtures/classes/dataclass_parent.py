from __future__ import annotations

from dataclasses import dataclass, field
from typing import Optional


@dataclass
class Block:
    seq: int
    previous: Optional["Block"]
    before: int = 0
    content: list[str] = field(default_factory=list)


@dataclass(frozen=True, kw_only=True)
class Link:
    self: int
    previous: Link | None = None


def chain(n: int) -> Block:
    block = Block(0, None)
    for i in range(n):
        block = Block(i + 1, previous=block)
        block.content.append(str(i))
        block.before = i
    return block


def total(block: Block) -> int:
    node = block.previous
    result = 0
    while node is not None:
        result += node.seq
        node = node.previous
    return result


head = chain(1800)
print(head.content, head.before, total(head))
print(chain(2))
print(chain(3) == chain(3), chain(2) == chain(3))
print(Link(self=3, previous=Link(self=0)))
