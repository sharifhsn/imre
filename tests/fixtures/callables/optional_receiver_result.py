from typing import Callable


class Outlet:
    value: str

    def __init__(self, value: str):
        self.value = value

    def echo(self, n: int) -> str:
        return self.value * n

    @property
    def display(self) -> str:
        print("property")
        return self.value.upper()


def get(active: bool) -> Outlet | None:
    print("get", active)
    if active:
        return Outlet("é")
    return None


def number() -> int:
    print("number")
    return 2


def run(fetch: Callable[[bool], Outlet | None], active: bool) -> None:
    try:
        print(fetch(active).value)
    except AttributeError as error:
        print(str(error))


run(get, True)
run(get, False)
