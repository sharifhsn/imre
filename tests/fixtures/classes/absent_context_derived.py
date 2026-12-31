from typing import IO


class Root:
    def __init__(self):
        self.count = 1


class Holder(Root):
    handle: IO[bytes]


item = Holder()
print(hasattr(item, "handle"))
with open("/dev/null", "rb") as src:
    item.handle = src
    print(item.handle.read(1), hasattr(item, "handle"))
print(item.handle.closed)
