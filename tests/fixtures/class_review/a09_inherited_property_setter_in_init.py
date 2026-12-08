# The property lives on the base; the subclass initializer assigns through it.
class Base:
    def __init__(self) -> None:
        self._level = 0

    @property
    def level(self) -> int:
        return self._level

    @level.setter
    def level(self, value: int) -> None:
        self._level = value * 2


class Child(Base):
    def __init__(self, start: int) -> None:
        super().__init__()
        self.extra = 1
        self.level = start + 1


c = Child(4)
print(c.level, c._level, c.extra)
