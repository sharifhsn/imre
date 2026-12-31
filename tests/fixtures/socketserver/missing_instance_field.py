"""A class attribute does not initialize a separate annotated field."""


class Partial:
    shared = True
    value: int

    def __init__(self) -> None:
        inspect(self)


def inspect(record: Partial) -> None:
    print(record.shared, hasattr(record, "value"))
    print(record.value)


try:
    Partial()
except AttributeError as exc:
    print(str(exc))
