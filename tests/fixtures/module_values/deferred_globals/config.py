class Entry:
    def __init__(self, count: int):
        self.count = count


entry: Entry
size: int


def initialize(count: int) -> None:
    global entry, size
    entry = Entry(count)
    size = count


def current() -> int:
    return entry.count + size


def advance() -> None:
    global size
    size += 1
