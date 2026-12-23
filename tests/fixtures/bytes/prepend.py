"""Prepending to immutable bytes must preserve any observable suffix."""


def translate(table: bytes, offsets: list[int]) -> bytes:
    result = b""
    pos = 0
    while pos < len(offsets):
        i = offsets[pos]
        result = table[i : i + 1] + result
        pos += 1
    return result


def pack(values: list[int]) -> bytes:
    pos = len(values)
    result = b""
    while pos:
        pos -= 1
        result = bytes([values[pos]]) + result
    return result


def gather(packet: bytes, spans: list[tuple[int, int]], seed: bytes) -> bytes:
    result = seed
    for start, stop in spans:
        result = packet[start:stop] + result
    return result


def save_suffixes(seed: bytes, prefixes: list[bytes], saved: list[bytes]) -> bytes:
    result = seed
    for prefix in prefixes:
        saved.append(result)
        result = prefix + result
    return result


def prepend_from_self(seed: bytes, steps: int) -> bytes:
    result = seed
    for i in range(steps):
        start = (2 * i) % len(result)
        result = result[start : start + 1] + result
    return result


def unpack(frames: list[bytes]) -> bytes:
    result = b""
    while frames:
        # Computing the stop removes the frame from the list.
        result = frames[-1][1 : 1 + frames.pop()[0]] + result
    return result


def pack_until_overflow(fields: list[tuple[list[int], int]]) -> bytes:
    result = b""
    for tag, field in fields:
        try:
            result = field.to_bytes(1, "big") + result
        except OverflowError:
            break
        # A single starred entry can contribute zero, one or many bytes.
        result = bytes([*tag]) + result
    return result


def main() -> None:
    table = bytes([255, 0, 128])
    offsets = [0, 2, -1, 1, -2, 3, 2**100, -(2**100), -3, -4]
    for alphabet in [table, table[::-1], b"\xff", b""]:
        print(translate(alphabet, offsets))
    print(translate(table, []), pack([]))

    # A full slice followed by concat with empty bytes returns the original
    # object, even when it's a one-byte value outside the singleton cache.
    one = bytes(bytearray(b"\xff"))
    print(translate(one, [4, 0, 9]) is one)
    print(gather(table, [(3, 2), (0, 3), (1, 1)], b"") is table)
    print(gather(one, [], table) is table)

    ramp = list(range(256))
    payload = pack(ramp)
    for i in ramp:
        cached = payload[i : i + 1]
        assert pack([i]) is cached, f"packed byte {i}"
        assert bytes([i]) is cached, f"constructed byte {i}"

    saved: list[bytes] = []
    with open("packets.bin", "wb") as stream:
        stream.write(pack(ramp * 33))
        stream.write(translate(payload, ramp * 33))
        stream.write(gather(payload, [(0, 1), (8, 240), (-7, 260)] * 33, payload))
        stream.write(prepend_from_self(payload, 257))
        stream.write(save_suffixes(payload, [payload, b"", b"\0", table], saved))
        for suffix in saved:
            stream.write(suffix)
        stream.write(payload)
    print(saved[1] is saved[2])

    print(unpack([bytes([2, i, 0, 255]) for i in range(10)]))
    try:
        print(unpack([b"", table, payload, table]))
    except IndexError:
        print("missing frame length")
    fields = [([7, 9], 128), ([], 255), ([3], 17), ([4], 256), ([5], 5)]
    print(pack_until_overflow(fields))
    for invalid in [-1, 256, 2**100]:
        try:
            print(pack([invalid] + ramp))
        except ValueError as error:
            print(error)


main()
