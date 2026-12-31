import enum


class Phase(enum.IntEnum):
    zero = 0
    begin = 10
    mark = 2
    alias = 10
    mirror = mark
    fresh = enum.auto()


for n in [0, 2, 10, 11, 1, 1000000000000000000000]:
    try:
        print(n, Phase(n).name)
    except ValueError as e:
        print("unknown", str(e))
