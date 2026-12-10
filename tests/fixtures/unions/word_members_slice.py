"""Indexing and slicing a value declared `bytes | bytearray` keep what CPython
gives each: an index is an int, a slice of bytes is bytes and a slice of a
bytearray is a new bytearray. A slice of the word is itself bytes or a
bytearray, and a local bound to it holds those members until it is bound again."""


def head(sequence: bytes | bytearray, zone: int = 4) -> str:
    size: int = len(sequence)
    found = sequence[: min(size, zone)]
    lowered = found.lower()
    if b"ab" not in lowered:
        return "none " + type(found).__name__
    return type(found).__name__ + " " + found.decode("ascii", errors="ignore")


def ends(sequence: bytes | bytearray) -> int:
    return sequence[0] + sequence[-1]


def parts(sequence: bytes | bytearray, skip: bool) -> str:
    base = sequence if not skip else sequence[1:]
    out = ""
    for at in range(0, len(base), 2):
        cut = base[at : at + 2]
        if not cut:
            break
        out += str(cut, "ascii") + "|"
    return out


def stride(sequence: bytes | bytearray) -> bytes | bytearray:
    return sequence[::-2]


def rebound(sequence: bytes | bytearray, prefix: bytes) -> str:
    # Each binding gives the local the members of its value.
    cut = sequence[1:3]
    if prefix:
        cut = prefix + cut
    text = cut.decode("ascii")
    cut = sequence[:1]
    return text + "/" + cut.decode("ascii") + "/" + type(cut).__name__


def main() -> None:
    fixed = b"ABcdef"
    growing = bytearray(b"xyAB12")
    print(head(fixed), head(growing), head(b"zz"), head(bytearray(b"q")))
    print(ends(fixed), ends(growing))
    print(parts(fixed, False), parts(growing, True))
    print(stride(fixed), stride(growing))
    print(rebound(fixed, b""), rebound(growing, b""), rebound(fixed, b">"))
    piece = growing[1:3]
    piece.append(33)
    print(piece, growing, growing[2], growing[-1], len(growing[10:]))
    print(growing[::2], growing[4:1:-1], growing[-2:], bytearray(b"a'b")[:])
    try:
        print(growing[9])
    except IndexError as error:
        print("IndexError", error)
    try:
        print(ends(bytearray()))
    except IndexError as error:
        print("IndexError", error)
    try:
        print(growing[::0])
    except ValueError as error:
        print("ValueError", error)


main()
