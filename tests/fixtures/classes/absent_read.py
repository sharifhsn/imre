from typing import IO


class Holder:
    handle: IO[bytes]

    def __init__(self):
        pass


item = Holder()
print(hasattr(item, "handle"))
try:
    print(item.handle.read(1))
except AttributeError as exc:
    print(str(exc))
