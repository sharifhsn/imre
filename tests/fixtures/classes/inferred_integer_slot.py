"""An absent integer, Python zero and a heap integer have distinct states."""


class Index:
    def __init__(self, label: str):
        self.label = label

    def put(self, n: int):
        self.count = n

    def reset(self):
        self.count = 0

    def clone(self):
        self.other = self.count


def locate(idx: Index) -> Index:
    print("receiver", idx.label)
    return idx


def change(idx: Index, n: int):
    print("value", idx.label)
    idx.count = n
    return n


def show(idx: Index):
    print(hasattr(idx, "count"), getattr(idx, "count", -7))
    try:
        print(locate(idx).count)
    except AttributeError:
        print("absent")


def visit():
    idx = Index("x")
    show(idx)
    idx.reset()
    show(idx)
    idx.clone()
    print(idx.other, hasattr(idx, "other"))
    idx.put(1 << 114)
    show(idx)
    locate(idx).count += change(idx, 5)
    show(idx)
    del idx.count
    show(idx)
    setattr(idx, "count", -(1 << 84))
    print(getattr(idx, "count"))
    delattr(idx, "count")
    try:
        del idx.count
    except AttributeError:
        print("deleted")


visit()
