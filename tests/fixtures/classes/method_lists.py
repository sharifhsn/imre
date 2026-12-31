from __future__ import annotations


class Cell:
    def __init__(self, grid: Grid, pos: int) -> None:
        self.grid = grid
        self.pos = pos

    def connect(self) -> None:
        self.neighbors = []
        self.neighbors.append(self.grid.cells[(self.pos + 1) % 3])

    def add(self, other: Cell) -> None:
        self.neighbors.append(other)


class Grid:
    def __init__(self) -> None:
        self.cells = [Cell(self, i) for i in range(3)]
        for child in self.cells:
            child.connect()
        self.reset()

    def reset(self) -> None:
        self.last = -1
        self.indices = []

    def visit(self, n: int) -> None:
        self.last = n
        self.indices.append(n)


def check() -> None:
    grid = Grid()
    grid.visit(2)
    first = grid.cells[0]
    first.add(first)
    saved = first.neighbors
    print(grid.last, grid.indices, len(saved), saved[1] is first)
    first.connect()
    print(len(first.neighbors), len(saved))
    for i in range(900):
        grid = Grid()
        grid.visit(i)
    print(grid.indices, saved[0].grid.cells[0] is first)


check()
