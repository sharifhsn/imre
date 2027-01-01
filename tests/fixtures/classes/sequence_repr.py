from typing import Sequence


class Root:
    def __init__(self, name: str) -> None:
        self.name = name


class A(Root):
    def __repr__(self) -> str:
        print("repr", self.name)
        return "A-" + self.name


class B(Root):
    def __repr__(self) -> str:
        print("other", self.name)
        return "B!"


def render(sequence: Sequence[Root]) -> None:
    print(f"field={sequence!r}")
    print(repr(sequence))


a: Root = A("alpha")
b: Root = B("beta")
animals: list[Root] = [a, b]
render(animals)
render((a,))
render([])
