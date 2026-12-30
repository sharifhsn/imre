class Packet:
    __slots__ = ()
    units = 10


def receiver(p: Packet) -> Packet:
    print("target")
    return p


def value() -> int:
    print("value")
    return 25


p = Packet()
try:
    receiver(p).units = value()  # ty: ignore[missing-slot]
    print("stored")
except AttributeError as exc:
    print(str(exc))
print(p.units, Packet.units)
