class Packet:
    __slots__ = ()
    units = [10]


p = Packet()
try:
    p.units.append(4)
    print("stored")
except AttributeError as exc:
    print(str(exc))
print(p.units, Packet.units)
