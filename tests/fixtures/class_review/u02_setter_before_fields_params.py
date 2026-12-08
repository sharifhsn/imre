# The same shape using only parameter-typed fields (no literal or ty inference).
class Gauge:
    def __init__(self, start: int, history: list[int]) -> None:
        self.level = start
        self.history = history

    @property
    def level(self) -> int:
        return self.history[-1]

    @level.setter
    def level(self, value: int) -> None:
        self.history.append(value)


try:
    g = Gauge(5, [0])
    print("constructed", g.level, g.history)
except AttributeError as error:
    print("AttributeError")
