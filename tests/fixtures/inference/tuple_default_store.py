"""A defaulted parameter may first receive a tuple inside the function."""


def position() -> tuple[int, int]:
    print("lookup")
    return 11, 17


def alone(pair=None):
    if pair is None:
        pair = position()
    return pair[0] - pair[1]


def both(pair=None):
    if pair is None:
        pair = position()
    return pair[0] + pair[1]


print(alone())
print(both())
print(both((8, 3)))
print(both(None))
