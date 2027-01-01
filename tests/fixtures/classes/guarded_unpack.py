"""A selected tuple is owned once and its optional members retain tags."""


class PairStack:
    def __init__(self):
        self.first: str | None = None
        self.second: str | None = None
        self.pairs: list[tuple[str, str]] = []

    def push(self, a: str, b: str):
        if self.first is not None:
            assert self.second is not None
            self.pairs.append((self.first, self.second))
        self.first = a
        self.second = b

    def pop(self):
        self.first, self.second = (
            (None, None) if not self.pairs else self.pairs.pop()
        )
        print(self.first, self.second, len(self.pairs))

    def take(self, yes: bool):
        self.second, self.first = self.pairs.pop() if yes else (None, None)
        print(self.first, self.second, len(self.pairs))


s = PairStack()
s.push("", "old")
s.push("a", "b")
s.push("c", "d")
s.pop()
s.pop()
s.pop()
s.push("x", "y")
s.push("z", "w")
s.take(True)
s.take(False)
