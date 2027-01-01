"""An inherited classmethod uses the enclosing class's private spelling."""


class _Parent:
    @classmethod
    def label(cls, value: int) -> str:
        return cls.__prefix() + str(value)

    @classmethod
    def __prefix(cls) -> str:
        return "parent "


class Child(_Parent):
    @classmethod
    def own_label(cls, value: int) -> str:
        return cls.__prefix() + str(value)

    @classmethod
    def __prefix(cls) -> str:
        return "child "


print(_Parent.label(1))
print(Child.label(2))
print(Child.own_label(3))
