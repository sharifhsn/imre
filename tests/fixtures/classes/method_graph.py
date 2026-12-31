from __future__ import annotations


class Link:
    def __init__(self, owner: Group) -> None:
        self.owner = owner


class Group:
    def __init__(self, number: int) -> None:
        self.number = number

    def connect(self) -> None:
        self.leader = self
        self.link = Link(self)


def check() -> None:
    group = Group(8)
    print(hasattr(group, "leader"))
    group.connect()
    old = group.link
    group.connect()
    print(old is group.link, old.owner is group, group.leader is group)
    for number in range(1600):
        group = Group(number)
        group.connect()
    print(old.owner.leader.number, group.link.owner.number)


check()
