"""Templates choose fields after all arguments have been evaluated once."""

from io import StringIO


def arg(value: int) -> int:
    print(value)
    return value


print("{{{1:#04x}}} {label!a} {0:>5d} {1}".format(arg(1), arg(2), arg(3), label="π"))
print("{:>6s} {:#x} {:.2f} {} {!r}".format("猫", -789, 1.25, True, "hi"))
print("no fields".format(arg(4)))
print("[{0!s}] {0!r}".format(b"\x80"))
print("{{}}{}".format(""))
print("number {}".format(1 << 128))
text = "some text"
print("{}".format(text) is text)
try:
    print("{:s}".format(arg(5), arg(6)))
except ValueError:
    print("invalid specifier")

bound = 1 << 62
for n in [0, -1, 123, -15, 65535, -bound, bound - 1, -bound - 1, bound, -(1 << 128)]:
    print("<{0:02x}/{0:040X}/{0:041x}/{0:x}/{0:4x}>".format(n))
    print(bin(n), oct(n), hex(n))
try:
    print("n={:099999999999999999999999x}".format(1))
except ValueError:
    print("width overflow")
print(hex(True), oct(False), bin(True))
print(b"inside %%[%b]%%" % b"\xff\x00", b"%s" % b"")
line = b"two bytes"
print(b"%s" % line is line)

stream = StringIO()
print("λ", file=stream)
print(file=stream)
print(repr(stream.getvalue()))
