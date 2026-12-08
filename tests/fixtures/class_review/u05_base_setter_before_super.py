# The base's property setter runs before super().__init__() has created `history`.
# CPython raises AttributeError from the setter.
class Base:
    def __init__(self) -> None:
        self.history = [0]

    @property
    def level(self) -> int:
        return self.history[-1]

    @level.setter
    def level(self, value: int) -> None:
        self.history.append(value)


class Child(Base):
    def __init__(self, start: int) -> None:
        self.level = start + 1
        super().__init__()


try:
    c = Child(4)
    print("constructed", c.level, c.history)
except AttributeError:
    print("AttributeError")
