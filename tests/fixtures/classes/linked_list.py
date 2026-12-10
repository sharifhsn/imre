"""A doubly linked list of 100,000 nodes is built, traversed and dropped."""


class Link:
    value: int
    prev: "Link | None"
    next: "Link | None"

    def __init__(self, value: int) -> None:
        self.value = value
        self.prev = None
        self.next = None


class Chain:
    head: Link | None
    tail: Link | None
    count: int

    def __init__(self) -> None:
        self.head = None
        self.tail = None
        self.count = 0

    def push(self, value: int) -> None:
        link = Link(value)
        tail = self.tail
        if tail is None:
            self.head = link
        else:
            tail.next = link
            link.prev = tail
        self.tail = link
        self.count += 1

    def forward(self) -> int:
        total = 0
        link = self.head
        while link is not None:
            total += link.value
            link = link.next
        return total

    def backward(self) -> int:
        total = 0
        steps = 0
        link = self.tail
        while link is not None:
            total += link.value * (steps % 7)
            steps += 1
            link = link.prev
        return total

    def unlink(self) -> int:
        # Clearing the back links leaves one long owning chain.
        cleared = 0
        link = self.head
        while link is not None:
            link.prev = None
            cleared += 1
            link = link.next
        self.tail = None
        return cleared


def fill(count: int) -> Chain:
    chain = Chain()
    for value in range(count):
        chain.push(value)
    return chain


def single(count: int) -> Link:
    head = Link(0)
    link = head
    for value in range(1, count):
        following = Link(value)
        link.next = following
        link = following
    return head


chain = fill(100000)
print(chain.count, chain.forward(), chain.backward())
tail = chain.tail
if tail is not None:
    before = tail.prev
    if before is not None:
        print(tail.value, before.value, before.next is tail)
print(chain.unlink())
# The whole unlinked chain is released here, one node after another.
chain = fill(10)
print(chain.count, chain.forward())

# This list keeps its cycles when it is dropped.
cyclic = fill(100000)
print(cyclic.forward())
cyclic = fill(3)
print(cyclic.backward())

# A singly linked chain owns each successor and frees without recursion.
head = single(100000)
length = 0
cursor: Link | None = head
while cursor is not None:
    length += 1
    cursor = cursor.next
print(length)
head = Link(-1)
print(head.value)

# A ring closes on itself.
ring = single(5)
last = ring
while True:
    following = last.next
    if following is None:
        break
    last = following
last.next = ring
ring.prev = last
walker = ring
seen = 0
for _ in range(12):
    seen += walker.value
    following = walker.next
    if following is not None:
        walker = following
print(seen, walker.value)
