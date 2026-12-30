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


def run(active: bool) -> None:
    try:
        print(get(active).echo(number()) + get(active).value)
    except AttributeError as error:
        print(str(error))


run(True)
run(False)


def show(active: bool) -> None:
    try:
        print(get(active).display)
    except AttributeError as error:
        print(str(error))


show(True)
show(False)
