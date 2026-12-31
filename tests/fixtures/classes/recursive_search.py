class Link:
    def __init__(self, label):
        self.label = label

    def connect(self):
        self.next = self

    def resolve(self, shorten=False):
        node = self.next
        if node.label != self.label:
            node = node.resolve(shorten)
            if shorten:
                self.next = node
        return node

    def touch(self, count):
        if count:
            self.next.touch(count - 1)
        print(self.label)


def exercise():
    a = Link(1)
    b = Link(2)
    c = Link(3)
    a.connect()
    b.connect()
    c.connect()
    a.next = b
    b.next = c
    a.touch(2)
    print(a.resolve().label, a.next.label)
    print(a.resolve(True).label, a.next.label)


exercise()
