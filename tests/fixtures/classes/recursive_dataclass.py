"""Dataclasses that refer to their own class, with and without real cycles."""

from dataclasses import dataclass, field


@dataclass
class Item:
    value: int
    next: "Item | None" = None


@dataclass
class Folder:
    name: str
    parent: "Folder | None" = None
    children: list["Folder"] = field(default_factory=list)


@dataclass
class Pair:
    label: str
    other: "Pair | None" = None


def chain(count: int) -> Item:
    head = Item(0)
    item = head
    for value in range(1, count):
        following = Item(value)
        item.next = following
        item = following
    return head


# Acyclic values of a self-referential class.
left = chain(4)
right = chain(4)
print(left)
print(left == right, left is right, left != right)
tail = right
while True:
    following = tail.next
    if following is None:
        break
    tail = following
tail.value = 99
print(left == right)
print(right)
print(Item(1) == Item(1), Item(1) == Item(2), Item(1, Item(2)) == Item(1, Item(2)), Item(1, Item(2)) == Item(1))

# A self-loop and a two-cycle print the recursion marker.
loop = Item(7)
loop.next = loop
print(loop)
print(loop == loop)
first = Pair("first")
second = Pair("second", first)
first.other = second
print(first)
print(second)
print(first == first, first == second)

# Parent links through a list field.
root = Folder("root")
usr = Folder("usr", root)
root.children.append(usr)
usr.children.append(Folder("bin", usr))
print(root)
print(usr.children[0])
print(root == root, len(root.children), usr.parent is root)

# Long chains are compared and released without recursion.
long_left = chain(50000)
long_right = chain(50000)
count = 0
cursor: Item | None = long_left
while cursor is not None:
    count += 1
    cursor = cursor.next
print(count)
long_left = Item(0)
long_right = Item(0)
print(long_left == long_right)
