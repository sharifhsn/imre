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
        return n, str(n)


class Child(Stream):
    def pair(other, n: int) -> tuple[int, str]:
        return other.count + 3, "derived"


try:
    state = Child(4)
    print(state.code, state.label, state.count)
except (AttributeError, TypeError, ValueError, IndexError, NameError, AssertionError, RuntimeError) as exc:
    print(type(exc).__name__, str(exc))
