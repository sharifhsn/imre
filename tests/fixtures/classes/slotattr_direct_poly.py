class Packet:
    __slots__ = ()
    units = 10


class Child(Packet):
    __slots__ = ()


def build() -> Packet:
    return Child()


p = build()
try:
    p.units = 17  # ty: ignore[missing-slot]
    print("stored")
except AttributeError as exc:
    print(str(exc))
print(p.units, Packet.units)
