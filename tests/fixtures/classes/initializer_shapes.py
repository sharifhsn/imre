class Returned:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value
        return


class Escaped:
    value: int

    def __init__(self, value: int) -> None:
        self.value = escape(self) + value


def escape(cell: Escaped) -> int:
    return 1 if hasattr(cell, "value") else 10


class SelfRead:
    value: int

    def __init__(self, value: int) -> None:
        self.value = self.add(value)

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value


class Printed:
    value: int

    def __init__(self, value: int) -> None:
        print("constructing", value)
        self.value = value


class EarlyStore:
    data: dict[int, int]

    def __init__(self) -> None:
        self.data[0] = 1
        self.data = {}


class EarlyIndex:
    data: dict[int, int]
    key: int

    def __init__(self) -> None:
        self.data = {}
        self.data[self.key] = 1
        self.key = 0


class Twice:
    value: str

    def __init__(self, value: str) -> None:
        self.value = value
        self.value = value + value


class Aliased:
    value: int

    def __init__(self, value: int) -> None:
        alias = self
        alias.value = value + 1


class Asserted:
    value: int

    def __init__(self, value: int) -> None:
        assert self.value
        self.value = value


class Rebound:
    value: int

    def __init__(self, value: int) -> None:
        self = self
        self.value = value


class Missing:
    value: int

    def __init__(self, value: int) -> None:
        pass

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value


class Other:
    value: int

    def __init__(self, value: int) -> None:
        self.other = value


class Shared:
    shared = [1]
    n: int

    def __init__(self) -> None:
        self.shared = expose(self)
        self.n = 0


def expose(value: Shared) -> list[int]:
    return [value.n]


print(Returned(3).value, Escaped(5).value, Printed(7).value, Twice("ab").value)
print(Aliased(1).value, Rebound(4).value)
for attempt in range(6):
    try:
        if attempt == 0:
            SelfRead(1)
        elif attempt == 1:
            EarlyStore()
        elif attempt == 2:
            EarlyIndex()
        elif attempt == 3:
            Asserted(1)
        elif attempt == 4:
            Shared()
        else:
            Missing(2).add(1)
    except AttributeError as error:
        print(attempt, "AttributeError:", error)
missing = Missing(2)
print(hasattr(missing, "value"))
missing.value = 5
print(missing.add(1), hasattr(missing, "value"))
other = Other(9)
print(other.other, hasattr(other, "other"), hasattr(other, "value"))
