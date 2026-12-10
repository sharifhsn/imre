"""A test for one member of `Base | Mixin` also covers a class that inherits both."""


class Base:
    def __init__(self, size: int) -> None:
        self.size = size


class Mixin:
    def label(self) -> str:
        return "mixin"


class Both(Base, Mixin):
    def __init__(self, size: int) -> None:
        super().__init__(size)

    def label(self) -> str:
        return "both"


class Plain(Mixin):
    pass


def measure(value: Base | Mixin) -> str:
    if isinstance(value, Base):
        return "size " + str(value.size)
    return "label " + value.label()


print(measure(Base(1)))
print(measure(Both(2)))
print(measure(Plain()))
