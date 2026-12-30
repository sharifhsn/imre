from collections.abc import Iterator


class Source:
    def __init__(self, items: list[int]) -> None:
        self.items = items

    def __iter__(self) -> Iterator[int]:
        print("acquire")
        return iter(self.items)


items = [1, 2]
s = Source(items)
it = iter(s)
print("made")
print(next(it))
items.append(3)
print(next(it), next(it), next(it, 99))
for n in s:
    print("loop", n)


class Delayed:
    def __init__(self, items: list[int]) -> None:
        self.items = items

    def __iter__(self) -> Iterator[int]:
        print("pull")
        yield from self.items


def later() -> list[int]:
    print("later")
    return []


s = Source([1, 2])
for a, b in zip(s, later()):
    print(a, b)
print("done")

for a, b in zip(Delayed([2, 3]), later()):
    print(a, b)
print("end")


def failing() -> list[int]:
    print("failing")
    raise ValueError("init")


s = Source([1, 2])
try:
    for a, b in zip(s, failing()):
        print(a, b)
except ValueError as error:
    print(str(error))
print("done")
