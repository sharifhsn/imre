"""A local can keep the storage of a row selected before a scalar loop."""


class Chain:
    def __init__(self, parents: list[int]) -> None:
        self.parents = parents

    def collapse(self, vertex: int, update: bool) -> int:
        links = self.parents
        group = vertex
        parent = links[group]
        while parent != group:
            group = parent
            parent = links[group]
        if update:
            while vertex != group:
                next_vertex = links[vertex]
                links[vertex] = group
                vertex = next_vertex
        return group

    def shrink(self, alias: list[int], n: int) -> int:
        links = self.parents
        total = 0
        while n > 0:
            n -= 1
            alias.pop()
            total += links[n]
        return total


def check(parents: list[int], start: int) -> None:
    chain = Chain(parents)
    try:
        print(chain.collapse(start, False), parents)
        print(chain.collapse(start, True), parents)
    except IndexError as error:
        print(str(error), parents)


for value in [0, -1, -4, -5, 4, 1 << 96]:
    check([0, 0, 1, 2], value)
check([], 0)
check([1, 2, 3, 4, 5, 5], 0)
check([1, 1 << 81], 0)
check([1, -5, 2], 0)
path = [0, 0, 1]
try:
    print(Chain(path).shrink(path, 3))
except IndexError as error:
    print(str(error), path)
