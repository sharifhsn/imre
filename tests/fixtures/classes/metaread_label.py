class Shape:
    def __init__(self, name: str) -> None:
        self.name = name

    def label(self) -> str:
        return f"<{self.__class__.__name__} {self.name}>"


class Row(Shape):
    pass


class Column(Shape):
    pass


def inspect(item: Shape) -> None:
    print(item.label(), item.__class__.__name__, item.__class__.__module__, item.__class__.__qualname__)


inspect(Shape("base"))
inspect(Row("ñ"))
inspect(Column("Ω"))
