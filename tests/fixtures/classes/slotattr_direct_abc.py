from abc import ABC


class Base(ABC):
    __slots__ = ()
    units = 10


class Packet(Base):
    __slots__ = ("name",)

    def __init__(self, name: str):
        self.name = name


p = Packet("B")
try:
    p.units = 12  # ty: ignore[missing-slot]
    print("stored")
except AttributeError as exc:
    print(str(exc))
print(p.units, Packet.units)
