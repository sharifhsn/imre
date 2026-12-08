# After the setter "initializes" the property name, a read of it in __init__ runs the
# getter while `scale` is still unassigned. CPython raises AttributeError.
class Gauge:
    def __init__(self, start: int) -> None:
        self.raw = 0
        self.level = start
        self.shown = self.level
        self.scale = 3

    @property
    def level(self) -> int:
        return self.raw * self.scale

    @level.setter
    def level(self, value: int) -> None:
        self.raw = value


try:
    g = Gauge(5)
    print("constructed", g.shown, g.level)
except AttributeError:
    print("AttributeError")
