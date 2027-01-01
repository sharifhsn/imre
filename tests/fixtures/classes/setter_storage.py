"""A validating setter publishes a nullable field after successful assignment."""


class Label:
    def __init__(self, token: int):
        self.token = token

    @property
    def name(self) -> str | None:
        return self._name

    @name.setter
    def name(self, value: str | None) -> None:
        if value == "no":
            raise ValueError("refused")
        self._name = value


class Entry(Label):
    def __init__(self, token: int, extra: str):
        super().__init__(token)
        self.extra = extra


def check(owner: Label, alias: Label) -> None:
    try:
        owner.name = "no"
    except ValueError as err:
        print(str(err))
    try:
        print(owner.name)
    except AttributeError as err:
        print(str(err))
    owner.name = None
    print(alias.name is None, hasattr(alias, "_name"))
    alias.name = "λ"
    try:
        owner.name = "no"
    except ValueError:
        print(owner.name)
    del alias._name
    print(hasattr(owner, "_name"), owner.token)
    owner.name = "fresh"
    print(alias.name)


sample = Label(17)
check(sample, sample)
second = Entry(23, "private")
check(second, second)
print(second.extra)
