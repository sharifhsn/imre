class Cell:
    def __init__(self, position: int, fail: int) -> None:
        assert position != fail, "bad cell"
        self.value = position * 5


def make(count: int, fail: int) -> list[Cell]:
    cells = [None] * count
    for i in range(count):
        cells[i] = Cell(i, fail)
    return cells


def reversed_operands(count: int) -> int:
    fail = -1
    i = -3
    cells = count * [None]
    for i in range(count):
        cells[i] = Cell(i, fail)
    return i + len(cells)


for n in [-1, 0, 1, 3, 121]:
    result = make(n, -1)
    if result:
        result[0].value += 11
    print(len(result), sum(cell.value for cell in result), reversed_operands(n))
try:
    make(20, 7)
except AssertionError as error:
    print(str(error))
for n in [1 << 84, -(1 << 85)]:
    try:
        make(n, -1)
    except OverflowError:
        print("overflow")
