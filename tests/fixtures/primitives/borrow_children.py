"""A call can touch a child without replacing the caller's edge to it."""


class Child:
    def __init__(self, value: int) -> None:
        self.value = value


class Parent:
    def __init__(self, value: int) -> None:
        self.first = Child(value)
        self.second = Child(value + 1)


class Family(Parent):
    pass


def bump(child: Child, n: int) -> int:
    child.value += n
    return child.value


def swap(parent: Parent) -> int:
    parent.first = Child(75)
    return 1


def replace(child: Child, owner: Parent, depth: int) -> int:
    if depth:
        return replace(child, owner, depth - 1)
    swap(owner)
    return child.value


def run(family: Family) -> None:
    print(bump(family.first, 2))
    print(bump(family.first, swap(family)))
    print(bump(n=swap(family), child=family.first))
    print(replace(family.first, family, 2), family.first.value)
    print(replace(family.second, family, 2), family.second.value)


run(Family(10))
