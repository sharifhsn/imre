"""Sixty-four unrelated classes share a method; receivers rotate.

Stage 4 dispatch benchmark (call_mega64, variant: union); see notes/stage4-5-plan.md
section 7.2. Usage: call_mega64_union.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys


N = int(sys.argv[1]) if len(sys.argv) > 1 else 20000000


class Shape0:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 0


class Shape1:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 1


class Shape2:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 2


class Shape3:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 3


class Shape4:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 4


class Shape5:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 5


class Shape6:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 6


class Shape7:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 7


class Shape8:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 8


class Shape9:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 9


class Shape10:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 10


class Shape11:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 11


class Shape12:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 12


class Shape13:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 13


class Shape14:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 14


class Shape15:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 15


class Shape16:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 16


class Shape17:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 17


class Shape18:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 18


class Shape19:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 19


class Shape20:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 20


class Shape21:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 21


class Shape22:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 22


class Shape23:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 23


class Shape24:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 24


class Shape25:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 25


class Shape26:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 26


class Shape27:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 27


class Shape28:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 28


class Shape29:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 29


class Shape30:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 30


class Shape31:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 31


class Shape32:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 32


class Shape33:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 33


class Shape34:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 34


class Shape35:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 35


class Shape36:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 36


class Shape37:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 37


class Shape38:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 38


class Shape39:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 39


class Shape40:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 40


class Shape41:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 41


class Shape42:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 42


class Shape43:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 43


class Shape44:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 44


class Shape45:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 45


class Shape46:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 46


class Shape47:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 47


class Shape48:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 48


class Shape49:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 49


class Shape50:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 50


class Shape51:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 51


class Shape52:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 52


class Shape53:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 53


class Shape54:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 54


class Shape55:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 55


class Shape56:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 56


class Shape57:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 57


class Shape58:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 58


class Shape59:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 59


class Shape60:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 60


class Shape61:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 61


class Shape62:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 62


class Shape63:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 63


def run(shapes: list[Shape0 | Shape1 | Shape2 | Shape3 | Shape4 | Shape5 | Shape6 | Shape7 | Shape8 | Shape9 | Shape10 | Shape11 | Shape12 | Shape13 | Shape14 | Shape15 | Shape16 | Shape17 | Shape18 | Shape19 | Shape20 | Shape21 | Shape22 | Shape23 | Shape24 | Shape25 | Shape26 | Shape27 | Shape28 | Shape29 | Shape30 | Shape31 | Shape32 | Shape33 | Shape34 | Shape35 | Shape36 | Shape37 | Shape38 | Shape39 | Shape40 | Shape41 | Shape42 | Shape43 | Shape44 | Shape45 | Shape46 | Shape47 | Shape48 | Shape49 | Shape50 | Shape51 | Shape52 | Shape53 | Shape54 | Shape55 | Shape56 | Shape57 | Shape58 | Shape59 | Shape60 | Shape61 | Shape62 | Shape63], n: int) -> int:
    total = 0
    for i in range(n):
        total += shapes[i % 64].area(i & 7)
    return total


shapes: list[Shape0 | Shape1 | Shape2 | Shape3 | Shape4 | Shape5 | Shape6 | Shape7 | Shape8 | Shape9 | Shape10 | Shape11 | Shape12 | Shape13 | Shape14 | Shape15 | Shape16 | Shape17 | Shape18 | Shape19 | Shape20 | Shape21 | Shape22 | Shape23 | Shape24 | Shape25 | Shape26 | Shape27 | Shape28 | Shape29 | Shape30 | Shape31 | Shape32 | Shape33 | Shape34 | Shape35 | Shape36 | Shape37 | Shape38 | Shape39 | Shape40 | Shape41 | Shape42 | Shape43 | Shape44 | Shape45 | Shape46 | Shape47 | Shape48 | Shape49 | Shape50 | Shape51 | Shape52 | Shape53 | Shape54 | Shape55 | Shape56 | Shape57 | Shape58 | Shape59 | Shape60 | Shape61 | Shape62 | Shape63] = [Shape0(1), Shape1(2), Shape2(3), Shape3(4), Shape4(5), Shape5(6), Shape6(7), Shape7(8), Shape8(9), Shape9(10), Shape10(11), Shape11(12), Shape12(13), Shape13(14), Shape14(15), Shape15(16), Shape16(17), Shape17(18), Shape18(19), Shape19(20), Shape20(21), Shape21(22), Shape22(23), Shape23(24), Shape24(25), Shape25(26), Shape26(27), Shape27(28), Shape28(29), Shape29(30), Shape30(31), Shape31(32), Shape32(33), Shape33(34), Shape34(35), Shape35(36), Shape36(37), Shape37(38), Shape38(39), Shape39(40), Shape40(41), Shape41(42), Shape42(43), Shape43(44), Shape44(45), Shape45(46), Shape46(47), Shape47(48), Shape48(49), Shape49(50), Shape50(51), Shape51(52), Shape52(53), Shape53(54), Shape54(55), Shape55(56), Shape56(57), Shape57(58), Shape58(59), Shape59(60), Shape60(61), Shape61(62), Shape62(63), Shape63(64)]
print(run(shapes, N))
