"""Container protocol methods on a fixed-layout class."""


class Stack:
    def __init__(self) -> None:
        self.items: list[int] = []

    def push(self, value: int) -> None:
        self.items.append(value)

    def __len__(self) -> int:
        return len(self.items)

    def __getitem__(self, index: int) -> int:
        return self.items[index]

    def __setitem__(self, index: int, value: int) -> None:
        self.items[index] = value

    def __delitem__(self, index: int) -> None:
        self.items = self.items[:index] + self.items[index + 1 :]

    def __contains__(self, value: int) -> bool:
        return value in self.items

    def __reversed__(self) -> list[int]:
        return self.items[::-1]


def main() -> None:
    stack = Stack()
    print(len(stack), bool(stack))
    for value in [3, 1, 4, 1, 5]:
        stack.push(value)
    print(len(stack), bool(stack), stack[0], stack[4])
    stack[1] = 9
    del stack[0]
    print(len(stack), stack[0], 9 in stack, 3 in stack, 3 not in stack)
    for value in reversed(stack):
        print(value)
    print(list(reversed(stack)))
    print(stack.__len__(), stack.__contains__(4))
    if not stack:
        print("empty")
    while stack:
        del stack[0]
    print(len(stack))


main()
