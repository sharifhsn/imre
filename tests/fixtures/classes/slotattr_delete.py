class Packet:
    __slots__ = ()
    units = 10


p = Packet()
try:
    del p.units
    print("stored")
except AttributeError as exc:
    print(str(exc))
print(p.units, Packet.units)
