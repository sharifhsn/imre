class Packet:
    __slots__ = ()
    units = 10

    def __init__(self, n: int):
        self.units = n  # ty: ignore[missing-slot]


p = None
try:
    q = Packet(6)
    print(q.units)
    print("stored")
except AttributeError as exc:
    print(str(exc))
print(Packet.units)
