"""A data default may be replaced by a nullary value provider."""

from typing import Any, Callable


def make_default() -> Any:
    print("called")
    return "generated"


class Setting:
    default: Any | Callable[[], Any] | None

    def __init__(self, default: Any | Callable[[], Any] | None = None) -> None:
        self.default = default

    def read(self) -> Any:
        value = self.default
        if callable(value):
            return value()
        if value is None:
            return "missing"
        return value

    def report(self) -> None:
        value = self.default
        print(value is None, isinstance(value, str), callable(value), bool(value))
        print(self.read())


def dynamic(value: Any) -> None:
    data = Setting(value)
    data.report()


def run() -> None:
    setting = Setting()
    setting.report()
    setting.default = make_default
    setting.report()
    other = Setting(setting.default)
    setting.default = ""
    setting.report()
    other.report()
    setting.default = False
    setting.report()
    setting.default = "literal"
    setting.report()
    setting.default = None
    setting.report()
    dynamic(None)
    dynamic(0)
    dynamic(15)
    dynamic("")


run()
