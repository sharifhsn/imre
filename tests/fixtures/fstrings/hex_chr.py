"""Compare hexadecimal padding, signs, large integers, and chr's range checks."""

from builtins import hex as builtin_hex

for number in [0, 15, 255, -1, -255, 1 << 100, -(1 << 100)]:
    print(f"{number:x}|{number:6X}|{number:04x}|{number:04X}")
    print(hex(number), builtin_hex(number), f"{number:#06x}|{number:#8X}")
    print(r"\x{:02x}".format(number), "{:#06x}|{:#8X}".format(number, number))
    print(f"{number:#040X}|{number:41x}")
print(hex(-(1 << 255) - 1), "{0:x} {0:#X}".format(1 << 256))
print(hex(False), hex(True))
for text in ["", "é🦖", "e\u0301", "longer than width"]:
    print("|{:6s}|{:<6s}|{:>6s}|{:^6s}|".format(text, text, text, text))
    print(f"|{text:6s}|{text:<6s}|{text:>6s}|{text:^6s}|")
print(f"{False:03x}|{True:4X}")
for code in [0, 127, 0xff, 0x100, 0xd7ff, 0xe000, 0x1d120, 0x10ffff]:
    print(repr(chr(code)))
print(repr(chr(False)))
print(repr(chr(True)))
for code in [-1, 0x110000, 1 << 100]:
    try:
        print(chr(code))
    except ValueError as error:
        print(str(error))
