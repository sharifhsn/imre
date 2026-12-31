class Choices:
    label = "pick"

    @property
    def caption(self) -> str:
        print("matched")
        return self.label


class Other:
    label = "other"


def describe(value: object | None, show: bool, original: Choices) -> str:
    if value is not None and show and isinstance(value, Choices):
        print(value is original, original is value)
        return value.caption
    return "hidden"


def same(value: object, original: Choices) -> bool:
    return value is original and original is value


def check() -> None:
    things = Choices()
    print(describe(things, True, things))
    print(describe(Choices(), True, things))
    print(describe(Other(), True, things))
    print(describe(things, False, things))
    print(describe(None, True, things))
    print(describe("whatever", True, things))
    print(same(things, things), same(Other(), things), same(Choices(), things))


check()
