import os


class Choice:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value


def render(entry: str | Choice) -> str:
    if isinstance(entry, str):
        return entry.strip()
    return str(entry.value)


def hold(entry: Choice | str | None = None) -> str:
    if entry is None:
        return "missing"
    return render(entry)


def emit(entry: Choice | str) -> Choice | str:
    if entry:
        return entry
    return "empty"


for text in ["", " hi ", "猫"]:
    print(hold(emit(text)))
print(hold(Choice(1)), hold(), render(emit(Choice(42))))


class Child(Choice):
    pass


def value(record: Choice | str) -> int:
    if isinstance(record, Child):
        return record.value + 10
    if isinstance(record, Choice):
        return record.value
    return len(record)


def up(item: Choice) -> int:
    return value(item)


print(up(Choice(1)), up(Child(1)), value("hello"))


def path(x: Choice | str) -> str:
    return os.fspath(x)


print(path("x"))
try:
    print(path(Choice(1)))
except TypeError as exc:
    print(str(exc))


class Other:
    pass


def check(entry: Choice | str) -> bool:
    return isinstance(entry, Other)


print(check("ok"), check(Choice(1)))
