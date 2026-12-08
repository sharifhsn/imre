# The property setter runs inside __init__ before `history` exists.
# CPython raises AttributeError from the setter.
class Gauge:
    def __init__(self) -> None:
        self.level = 5
        self.history = [0]

    @property
    def level(self) -> int:
        return self.history[-1]

    @level.setter
    def level(self, value: int) -> None:
        self.history.append(value)


try:
    g = Gauge()
    print("constructed", g.level, g.history)
except AttributeError as error:
    print("AttributeError")
