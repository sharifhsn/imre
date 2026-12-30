class Base:
    build = int


class Derived(Base):
    pass


class Override(Base):
    build = float


def choose(flag: bool) -> Base:
    if flag:
        return Derived()
    return Override()


def inspect(item: Base) -> None:
    print(item.build is int, item.build is float, item.build.__name__)


print(Derived.build("34"), Override.build("-3.25"))
inspect(choose(True))
inspect(choose(False))
