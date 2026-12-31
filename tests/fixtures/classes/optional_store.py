class Leaf:
    def __init__(self, value: int) -> None:
        self.value = value


class Holder:
    def __init__(self, child: Leaf | None) -> None:
        self.child = child

    def take(self) -> int:
        print("take")
        self.child = None
        return 19

    def replace(self, leaf: Leaf) -> int:
        print("replace")
        self.child = leaf
        return 22


def assign(obj: Holder, other: Leaf) -> None:
    if obj.child is not None:
        obj.child.value = obj.replace(other)
    if obj.child is not None:
        try:
            obj.child.value = obj.take()
        except AttributeError as exc:
            print(str(exc))


a = Leaf(10)
b = Leaf(11)
owner = Holder(a)
assign(owner, b)
print(a.value, b.value, owner.child is None)
