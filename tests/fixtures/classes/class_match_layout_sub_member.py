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


class Forest:
    def __init__(self, root: Leaf):
        self.root = root


def read(value: Forest):
    match value:
        case Forest(root=Oak(n=k) as chosen):
            print(k, chosen.word)
        case Forest(root=Leaf(word=text)):
            print(text)
        case _:
            print("miss")


a = Leaf(8, "tiny")
b = Oak(33, "tree")
c = Elm(7, "fall")
read(Forest(a))
read(Forest(b))
read(Forest(c))
