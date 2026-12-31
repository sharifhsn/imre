class Entry:
    def __init__(self, group, pos):
        self.group = group
        self.pos = pos


class Group:
    def __init__(self, size):
        self.entries = [Entry(self, index) for index in range(size)]


def build(size: int) -> int:
    current = Group(size)
    return len(current.entries)


owner = Group(0)
saved = Group(3).entries
entry = Group(4).entries[2]
count = 0
for n in range(700):
    count += build(n % 6)
print(count, len(owner.entries))
print(saved[1].group.entries[2].pos, entry.group.entries[1].pos)
print(saved[2].group.entries is saved, entry.group.entries[2] is entry)
