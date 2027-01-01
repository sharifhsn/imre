"""Mixed accumulators keep the initial integer until the first float update."""


class Step:
    def __init__(self, size: float):
        self.size = size

    def weight(self):
        return self.size * 0.5


def measure(step: Step, repetitions: int):
    total = 0
    for i in range(repetitions):
        total += step.weight()
    print(total, isinstance(total, int))


def cells(width: int):
    row = [0] * width
    for i in range(width):
        x = i / (width - 1) * width
        y = (width - i) / width * width
        x = int(x)
        y = int(y)
        if x == width:
            x -= 1
        if y == width:
            y -= 1
        row[x] = y
    return row


measure(Step(1.5), 0)
measure(Step(1.5), 4)
measure(Step(-0.5), 3)
print(cells(5))
