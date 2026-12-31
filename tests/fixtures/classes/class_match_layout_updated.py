class Leaf:
    n: int
    word: str

    def __init__(self, n: int, word: str):
        self.n = n
        self.word = word


class Oak(Leaf):
    depth: int

    def __init__(self, n: int, word: str):
        super().__init__(n, word)
        self.depth = n + 12


class Elm(Leaf):
    pass


def render(node: Leaf) -> str:
    match node:
        case Oak(depth=n, word=label) as picked if n > 20:
            return label + str(picked.depth)
        case Leaf(word=text):
            return text
        case _:
            return "missing"


a = Leaf(8, "tiny")
b = Oak(33, "tree")
c = Elm(7, "fall")
print(render(a), render(b), render(c))
