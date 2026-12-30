class Window:
    def __init__(self, values: list[int]) -> None:
        self.left = values
        self.right = values

    def gap(self, i: int, j: int) -> int:
        a = self.left[i] * 3 - self.left[j]
        b = self.right[i] + self.right[j]
        return a * b

    def grow(self, i: int) -> int:
        saved = self.left[i] + 1
        self.right.append(saved)
        return saved + self.left[-1]


values = [0, 3, 1 << 91, -9]
window = Window(values)
for at in [0, 3, -1, -4, 4, -5, 1 << 83, -(1 << 83)]:
    try:
        print(window.gap(2, at))
    except IndexError as error:
        print(str(error))
for _ in range(20):
    print(window.grow(-1))
print(window.gap(2, -1), values)
