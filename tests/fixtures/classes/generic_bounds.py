from typing import Generic, TypeVar

E = TypeVar("E", bound=Exception)
K = TypeVar("K", bound=str)


class Fault(Exception):
    pass


class Failure(Generic[K, E]):
    def __init__(self, label: K, issue: E) -> None:
        self.label = label
        self.issue = issue

    def error(self) -> E:
        return self.issue


def create(label: str, reason: str) -> Failure[str, Fault]:
    return Failure(label, Fault(reason))


def report(failure: Failure[str, Fault]) -> None:
    print(failure.label, str(failure.error()))
    try:
        raise failure.error()
    except Fault:
        print("caught")


report(create("input", "missing"))
