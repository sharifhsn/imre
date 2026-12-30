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


a = Leaf(8, "tiny")
b = Oak(33, "tree")
c = Elm(7, "fall")
match b:
    case Leaf(n=r):
        print(r)
    case _:
        print("not leaf")
