"""setattr with a constant name and attribute stores through Any check the field."""

from typing import Any


class Tally:
    tally: int
    label: str

    def __init__(self) -> None:
        self.tally = 0
        self.label = "box"


class Gauge(Tally):
    limit: int

    def __init__(self) -> None:
        super().__init__()
        self.limit = 10


class Flag:
    tally: int
    raised: bool

    def __init__(self) -> None:
        self.tally = -1
        self.raised = False


def bump(value: Any, amount: int) -> None:
    setattr(value, "tally", amount)


def limit(value: object, amount: int) -> None:
    setattr(value, "limit", amount)


def relabel(value: Any, text: Any) -> None:
    setattr(value, "label", text)


def announce(log: list[str], text: str) -> int:
    log.append(text)
    return 3


def logged(value: Any, log: list[str]) -> None:
    setattr(value, "tally", announce(log, "value evaluated"))


box = Tally()
gauge = Gauge()
flag = Flag()
bump(box, 1)
bump(gauge, 2)
bump(flag, 3)
print(box.tally, gauge.tally, flag.tally)
limit(gauge, 99)
print(gauge.limit)
relabel(box, "renamed")
relabel(gauge, "gauge")
print(box.label, gauge.label)
log: list[str] = []
logged(box, log)
print(box.tally, log)
others: list[Any] = [5, "text", None]
for value in others:
    try:
        bump(value, 1)
    except AttributeError as error:
        print("AttributeError:", error)
print(box.tally, gauge.tally, flag.tally)
