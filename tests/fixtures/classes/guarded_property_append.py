"""A pure getter can expose a guarded optional. Mutations end the proof."""


class Profile:
    def __init__(self, name: str | None) -> None:
        self.name = name

    @property
    def name(self) -> str | None:
        """An unmodified backing field."""
        return self._name

    @name.setter
    def name(self, value: str | None) -> None:
        self._name = value

    def collect(self, items: list[str]) -> None:
        if self.name:
            items.append(self.name)
        if self.name is not None:
            items.append(self.name)

    def emit(self) -> str:
        if self.name is not None:
            return self.name
        return "unset"


class Inherited(Profile):
    pass


def run(name: str | None) -> None:
    items: list[str] = []
    profile = Profile(name)
    profile.collect(items)
    print(items, profile.emit())
    profile.name = None
    print(profile.emit())
    child = Inherited(name)
    child.collect(items)
    print(items, child.emit())


run("ready")
run("")
run(None)
