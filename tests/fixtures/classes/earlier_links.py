"""Child links can share earlier objects. A missing sibling remains an error."""


class Branch:
    def __init__(self, one=None, two=None):
        self.one = one
        self.two = two


def tree(n):
    return Branch(tree(n - 1), Branch()) if n > 0 else Branch()


def weight(link):
    left, right = link.one, link.two
    if left is None:
        return 3
    return 2 + weight(left) + weight(right)


def estimate(pair, factory=tree, measure=weight):
    _tag, depth = pair
    return measure(factory(depth))


def exercise() -> None:
    print(estimate((1, 9)))
    data: list[tuple[int, int]] = []
    for i in range(84):
        data.append((i, (i // 5) % 7))
    print(sum(map(estimate, data)))
    leaf = Branch()
    head = Branch(leaf, leaf)
    print(head.one is leaf, head.two is leaf, weight(head))
    try:
        print(weight(Branch(Branch())))
    except AttributeError as exc:
        print(str(exc))
    for i in range(25000):
        head = Branch(head, head)
    print(head.one is None, head.two is None)


exercise()
