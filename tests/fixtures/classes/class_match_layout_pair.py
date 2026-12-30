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


def read(value: tuple[Leaf, int]):
    match value:
        case (Oak(word=label), 1):
            print("oak", label)
        case (Leaf(word=label), count):
            print(label, count)
        case _:
            print("miss")


a = Leaf(8, "tiny")
b = Oak(33, "tree")
c = Elm(7, "fall")
read((a, 1))
read((b, 1))
read((c, 3))
