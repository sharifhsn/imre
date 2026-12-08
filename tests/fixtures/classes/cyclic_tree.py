"""A tree whose nodes point back at their parent; the cycles are leaked."""


class Node:
    name: str
    parent: "Node | None"
    children: list["Node"]

    def __init__(self, name: str, parent: "Node | None" = None) -> None:
        self.name = name
        self.parent = parent
        self.children = []
        if parent is not None:
            parent.children.append(self)

    def path(self) -> str:
        parent = self.parent
        if parent is None:
            return self.name
        return parent.path() + "/" + self.name

    def depth(self) -> int:
        count = 0
        node = self.parent
        while node is not None:
            count += 1
            node = node.parent
        return count

    def size(self) -> int:
        total = 1
        for child in self.children:
            total += child.size()
        return total

    def root(self) -> "Node":
        node = self
        while True:
            parent = node.parent
            if parent is None:
                return node
            node = parent


def build(depth: int, fanout: int) -> Node:
    root = Node("root")
    level = [root]
    for generation in range(depth):
        following = []
        for node in level:
            for index in range(fanout):
                following.append(Node(node.name[0] + str(generation) + str(index), node))
        level = following
    return root


def walk(node: Node, lines: list[str]) -> None:
    lines.append("  " * node.depth() + node.path())
    for child in node.children:
        walk(child, lines)


root = build(3, 2)
lines: list[str] = []
walk(root, lines)
for line in lines:
    print(line)
print(root.size(), len(root.children), root.parent is None)
leaf = root.children[1].children[0].children[1]
print(leaf.path(), leaf.depth(), leaf.root() is root, leaf.root().name)
parent = leaf.parent
if parent is not None:
    print(parent.name, len(parent.children), parent.children[1] is leaf)

# Reparenting rewires both directions.
other = root.children[0]
if parent is not None:
    parent.children.pop()
leaf.parent = other
other.children.append(leaf)
print(leaf.path(), other.size(), root.size())

# Many short-lived trees are built and abandoned with their cycles intact.
total = 0
for round_ in range(200):
    scratch = build(4, 2)
    total += scratch.size()
print(total)
