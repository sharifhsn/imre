class Options:
    maximum: int | None

    def __init__(self, value: int | None) -> None:
        self.maximum = value

    def can_append(self, count: int) -> bool:
        if self.maximum is not None:
            if self.maximum > 1:
                print("many")
            else:
                print("one")
        return self.maximum is None or count + 1 < self.maximum


print(Options(1).can_append(2))
print(Options(4).can_append(2))
print(Options(None).can_append(2))
