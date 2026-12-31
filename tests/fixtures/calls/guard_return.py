from typing import TypeGuard


class Entry:
    def __init__(self, count: int) -> None:
        self.count = count


def nonempty(value: Entry | None) -> TypeGuard[Entry]:
    return value is not None and value.count > 0


print(nonempty(None), nonempty(Entry(0)), nonempty(Entry(1)))
