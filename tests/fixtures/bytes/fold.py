def mix(data: bytes, x: int, factor: int, modulus: int) -> None:
    byte = -1
    for byte in data:
        x = x ^ byte
        x = x * factor % modulus
    else:
        print(x, byte)


def sparse(data: bytes, x: int) -> int:
    for byte in data:
        x = (x * 31 + byte) & 0xFF05
    return x


def indexed(data: bytes, i: int) -> None:
    x = 0
    byte = -1
    while i < len(data):
        byte = data[i]
        i += 1
        x = (x * 31 + byte) & 255
    print(i, byte, x)


payload = b"\x00\xff\x80abc" * 100
indexed(payload, -2)
for size in [0, 1, 2, 255, 256, 257, 258, 514, 515]:
    mix(payload[:size], -(2**100), 2**75 + 7, 2**32)
    print(sparse(payload[:size], 2**80))

for limit in [1, 2**61, 251, -256, 2**64]:
    mix(payload, -7, -13, limit)

mix(b"", 42, 3, 0)
try:
    mix(payload, 42, 3, 0)
except ZeroDivisionError:
    print("zero")
