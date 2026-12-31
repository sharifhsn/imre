from collections.abc import Sequence


class Param:
    count: int

    def __init__(self, declarations: Sequence[str] | None = None) -> None:
        self.count = 0 if declarations is None else len(declarations)


class Required(Param):
    def __init__(self, names: Sequence[str]) -> None:
        super().__init__(names)


class Explicit(Param):
    def __init__(self, names: Sequence[str]) -> None:
        super().__init__(declarations=names)


class Base:
    name: str

    def __init__(self, names: Sequence[str]) -> None:
        self.name = names[0] if names else "absent"


class Child(Base):
    def __init__(self, items: Sequence[str]) -> None:
        super().__init__(items)


def show(names: Sequence[str]) -> None:
    if not names:
        print("empty")
    print(bool(names), len(names))


names = ["a", "b"]
print(Required(names).count, Required(("x",)).count)
print(Explicit(("a", "b", "c")).count, Explicit([]).count)
print(Child(("text",)).name, Child(names).name, Child(()).name)
show(names)
show(("a",))
show(())
show([])
