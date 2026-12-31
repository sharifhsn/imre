class Packet:
    __slots__ = ("name",)
    units = 10

    def __init__(self, name: str):
        self.name = name


p = Packet("hi")
try:
    del p.units
    print("stored")
except AttributeError as exc:
    print(str(exc))
print(p.units, Packet.units)
