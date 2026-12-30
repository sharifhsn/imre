from typing import Any


class Port:
    key: int

    def __init__(point, n: int):
        point.key = n

    def __eq__(point, other: Any) -> bool:
        return isinstance(other, Port) and point.key == other.key

    __hash__: Any = None


a = Port(11)
b = Port(11)
c = Port(7)
print(a == b, b != c, a == c)
print(Port.__hash__ is None, a.__hash__ is None)
try:
    print(hash(a))
except TypeError as exc:
    print(str(exc))
