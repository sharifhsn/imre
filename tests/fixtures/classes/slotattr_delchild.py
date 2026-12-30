class Packet:
    __slots__ = ()
    units = 10


class Child(Packet):
    __slots__ = ()


p = Child()
try:
    del p.units
    print("stored")
except AttributeError as exc:
    print(str(exc))
print(p.units, Packet.units)
