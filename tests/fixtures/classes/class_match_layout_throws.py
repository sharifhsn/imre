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


def check(num: int) -> bool:
    if num == 33:
        raise LookupError("guard")
    return True


def render(node: Leaf) -> str:
    match node:
        case Oak(n=n, word=label) if check(n):
            return label + str(n)
        case Leaf(word=text):
            return text
        case _:
            return "missing"


a = Leaf(8, "tiny")
b = Oak(33, "tree")
c = Elm(7, "fall")
try:
    print(render(b))
except LookupError as exc:
    print(str(exc))
