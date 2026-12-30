class Packet:
    __slots__ = ("name",)
    units = 10

    def __init__(self, name: str):
        self.name = name


p = Packet("yes")
try:
    Packet.units = 20
    p.units = 17  # ty: ignore[missing-slot]
    print("stored")
except AttributeError as exc:
    print(str(exc))
print(p.units, Packet.units)
