"""A flag or message retains its Python type through writable storage."""


class Notice:
    message: str | bool

    def __init__(self, value: bool | str = False) -> None:
        self.message = value

    def describe(self) -> str:
        value = self.message
        if isinstance(value, str):
            return "text=" + value
        if value:
            return "enabled"
        return "disabled"


def report(message: str | bool | None) -> None:
    if message is None:
        print("unset")
        return
    print(bool(message), Notice(message).describe())


def run() -> None:
    flag = Notice()
    print(flag.describe())
    flag.message = "use a new option"
    print(flag.describe())
    flag.message = True
    print(flag.describe())
    report(None)
    report(False)
    report(True)
    report("")
    report("actual message")


run()
