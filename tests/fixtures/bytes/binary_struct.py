import struct
from struct import Struct, calcsize, pack, unpack


def packet(seq: int, name: bytes):
    record = Struct("!I2h?x6s")
    data = record.pack(seq, -128, 300, True, name)
    print(record.format, record.size, data.hex())
    with open("packet.bin", "wb") as stream:
        stream.write(data)
    with open("packet.bin", "rb") as stream:
        a, b, c, d, e = record.unpack(stream.read(record.size))
        print(a, b, c, d, e)


packet(0x12345678, b"abc")
packet(4294967295, b"truncate")
print(unpack("<qQ", pack("<qQ", -9223372036854775808, 18446744073709551615)))
print(struct.pack(">fdc", -0.0, 1.5, b"x").hex())
print(struct.unpack(">fdc", pack(">fdc", -2.0, 0.125, b"y")))
print(calcsize("b0l"), calcsize("=b0l"), calcsize("<2h 10xI"))
print(calcsize("P"), calcsize("@b2P"))
print(pack("@bL", -1, 1234).hex(), pack("=bL", True, 1234).hex())
print(unpack("0s", b""), pack("3x"), unpack("?", b"\x80"))

for value in [-1, 256, 1 << 200]:
    try:
        print(pack("B", value))
    except struct.error as exc:
        print(exc)
try:
    unpack("!I", b"abc")
except struct.error as exc:
    print(exc)
try:
    pack("c", b"xx")
except struct.error as exc:
    print(exc)
try:
    pack("<f", 1e300)
except OverflowError as exc:
    print(exc)
