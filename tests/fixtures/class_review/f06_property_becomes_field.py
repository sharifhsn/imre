# `self.level = 5` in __init__ goes through the property setter; `level` is not a field.
class Gauge:
    def __init__(self) -> None:
        self._level = 0
        self.level = 5

    @property
    def level(self) -> int:
        return self._level

    @level.setter
    def level(self, value: int) -> None:
        self._level = value * 2


g = Gauge()
print(g.level, g._level)
g.level = 7
print(g.level, g._level)
