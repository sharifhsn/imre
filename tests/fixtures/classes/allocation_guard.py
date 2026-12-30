class Tree:
    __slots__ = ("kind",)
    kind: int

    def __new__(cls, *args, **kwargs):
        """Only concrete nodes have an initializer."""
        assert cls is not Tree, "cannot allocate a tree"
        return object.__new__(cls)

    def label(self) -> int:
        return self.kind + 1


class Node(Tree):
    __slots__ = ("size",)
    size: int

    def __init__(self, n: int, size: int) -> None:
        self.kind = n
        self.size = size


class Leaf(Tree):
    __slots__ = ()

    def __init__(self, kind: int) -> None:
        self.kind = kind


class Another(Tree):
    __slots__ = ()

    def __init__(self, cls: int) -> None:
        self.kind = cls


def describe(x: Tree) -> None:
    print(x.label(), x.kind, isinstance(x, Node))


def number(value: int) -> int:
    print("arg", value)
    return value


def fail() -> int:
    raise ValueError("argument")


try:
    Tree(number(1), size=number(2))
except AssertionError as err:
    print(str(err))
try:
    Tree(number(3), size=fail())
except ValueError as earlier:
    print(str(earlier))
describe(Node(number(4), size=number(5)))
describe(Leaf(kind=number(6)))

try:
    Tree(cls=number(9))
except TypeError as repeated:
    print(str(repeated))


try:
    Another(cls=number(8))
except TypeError as repeated:
    print(str(repeated))
print(Another(7).kind)


class Item:
    def __new__(owner, *args, **kwargs):
        assert owner is not Item, "empty"
        return object.__new__(owner)


class Sub(Item):
    def __init__(self, x: int) -> None:
        super().__init__()
        self.x = x


class Child(Sub):
    pass


try:
    Item()
except AssertionError as e:
    print(str(e))

print(Child(3).x)
