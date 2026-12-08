# `self.level = ...` in the subclass goes through the base's property setter;
# no instance attribute named `level` exists.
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
    def raise_level(self) -> None:
        self.level = 21


c = Child()
c.raise_level()
print(c.level, c._level)
