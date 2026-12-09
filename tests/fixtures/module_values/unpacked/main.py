import codes
from codes import FIRST, MAPPED, SECOND

WIDTH, HEIGHT = 4, 5
LABEL, UNIT = "area", "cm"


def area() -> str:
    return LABEL + "=" + str(WIDTH * HEIGHT) + UNIT


def describe(data: bytes) -> str:
    return ",".join([codes.kind(status) for status in data])


print(describe(b"VMDIx"))
print(codes.VALID, MAPPED, codes.DEVIATION, codes.IGNORED)
print(codes.NAME, codes.SIZE, FIRST + SECOND, codes.RATIO, codes.ENABLED)
print(codes.LOW, codes.HIGH, codes.span())
print(codes.grow(), codes.grow(), codes.EVENS, codes.ODDS)
print(area())

left, right = WIDTH + 1, HEIGHT + 1
print(left * right)
