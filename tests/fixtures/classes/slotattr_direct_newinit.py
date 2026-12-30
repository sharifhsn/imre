class Packet:
    __slots__ = ("name",)
    units = 10

    def __init__(self, name: str):
        self.name = name
        self.units = 99  # ty: ignore[missing-slot]


p = None
try:
    q = Packet("n")
    print(q.name, q.units)
    print("stored")
except AttributeError as exc:
    print(str(exc))
print(Packet.units)
