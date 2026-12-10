# The same, with the setter call inside a branch of __init__.
class Gauge:
    def __init__(self, loud: bool) -> None:
        self._level = 0
        if loud:
            self.level = 5
        else:
            self.level = 1

    @property
    def level(self) -> int:
        return self._level

    @level.setter
    def level(self, value: int) -> None:
        self._level = value * 2


for loud in [True, False]:
    g = Gauge(loud)
    print(g.level, g._level)
