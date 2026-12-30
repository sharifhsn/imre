class Leaf:
    n: int
    word: str

    def __init__(self, n: int, word: str):
        self.n = n
        self.word = word


class Oak(Leaf):
    pass


class Elm(Leaf):
    pass


def render(node: Leaf | None) -> str:
    match node:
        case None | Oak():
            return "nil-or-oak"
        case Leaf(word=text):
            return text
        case _:
            return "missing"


a = Leaf(8, "tiny")
b = Oak(33, "tree")
c = Elm(7, "fall")
print(render(None), render(a), render(b), render(c))
