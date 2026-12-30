class Packet:
    __slots__ = ()
    units = 10


p = Packet()
try:
    p.units = 12  # ty: ignore[missing-slot]
    print("stored")
except AttributeError as exc:
    print(str(exc))
print(p.units, Packet.units)
