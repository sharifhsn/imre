class Stream:
    count: int
    code: int
    label: str

    def __init__(self, count: int):
        self.count = count
        self.code, self.label = self.result()

    def result(self) -> tuple[int, str]:
        return self.pair(self.count)

    def pair(self, n: int) -> tuple[int, str]:
        self.count = n + 1
        return self.count, "changed"


try:
    state = Stream(4)
    print(state.code, state.label, state.count)
except (AttributeError, TypeError, ValueError, IndexError, NameError, AssertionError, RuntimeError) as exc:
    print(type(exc).__name__, str(exc))
