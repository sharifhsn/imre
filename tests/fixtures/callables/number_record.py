class Job:
    def __init__(self, name: str, pinned: bool) -> None:
        self.name = name
        self.pinned = pinned


def run(queue: list[Job], items: list[Job]) -> None:
    def key(item: Job) -> tuple[bool, float]:
        try:
            rank: float = queue.index(item)
        except ValueError:
            rank = float("inf")
        return not item.pinned, rank

    for item in sorted(items, key=key):
        print(item.name, item.pinned)
    queue.append(items[0])
    for item in sorted(items, key=key):
        print(item.name, item.pinned)
    print("end")


x = Job("x", False)
other = Job("other", False)
a = Job("a", True)
b = Job("b", True)
run([other, b, x, b], [x, a, b, other])
run([x, x, other, a], [other, x, x, b, a])
run([], [b, other, x, a])
