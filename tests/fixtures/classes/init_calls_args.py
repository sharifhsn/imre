class Stream:
    count: int
    code: int
    label: str

    def __init__(self, count: int):
        self.count = count
        self.code, self.label = self.result()

    def result(self) -> tuple[int, str]:
        a, b = self.pair(self.count)
        return self.pair(a, b)

    def pair(self, n: int, word: str = "ok") -> tuple[int, str]:
        return n, word + "!"


try:
    state = Stream(4)
    print(state.code, state.label, state.count)
except (AttributeError, TypeError, ValueError, IndexError, NameError, AssertionError, RuntimeError) as exc:
    print(type(exc).__name__, str(exc))
