from collections.abc import Iterator


class Tree:
    def __init__(self, values: list[int], depth: int) -> None:
        self.values: list[int] = values
        self.depth: int = depth

    def walk(self) -> Iterator[int]:
        yield self.depth
        if self.depth > 0:
            yield from Tree(self.values, self.depth - 1).walk()
        yield from self.values

    def levels(self) -> Iterator["Tree"]:
        yield self
        if self.depth > 0:
            yield from Tree([self.depth], self.depth - 1).levels()


def countdown(start: int) -> Iterator[int]:
    if start > 0:
        yield start
        yield from countdown(start - 1)
    yield -start


def inner(limit: int) -> Iterator[int]:
    for index in range(limit):
        yield index


def outer() -> Iterator[int]:
    yield -1
    yield from inner(2)
    yield from [7, 8]
    yield from (9, 10)
    yield from range(11, 13)
    saved = inner(3)
    next(saved)
    yield from saved
    yield 100


def letters() -> Iterator[str]:
    yield from "ab"
    yield from {"k": 1}
    yield from ["x" + letter for letter in "yz"]


def flatten(rows: list[list[int]]) -> Iterator[int]:
    for row in rows:
        yield from row


tree = Tree([7, 8], 2)
print(list(tree.walk()))
print([(level.depth, level.values) for level in tree.levels()])
print(list(countdown(3)))
print(list(outer()))
print(list(letters()))
print(list(flatten([[1], [], [2, 3]])))
walker = tree.walk()
print(next(walker), next(walker))
print(sum(walker))
