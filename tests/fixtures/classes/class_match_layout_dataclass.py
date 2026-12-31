from dataclasses import dataclass


@dataclass
class Leaf:
    n: int
    word: str


@dataclass
class Oak(Leaf):
    pass


@dataclass
class Elm(Leaf):
    pass


def render(node: Leaf) -> str:
    match node:
        case Oak(n=n, word=label) if n > 20:
            return label + str(n)
        case Leaf(word=text):
            return text
        case _:
            return "missing"


a = Leaf(8, "tiny")
b = Oak(33, "tree")
c = Elm(7, "fall")
print(render(a), render(b), render(c))
