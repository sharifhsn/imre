"""Truth and ownership across both tagged integer boundaries."""


def choose(ok: bool, n: int) -> bool | int:
    return ok and n


def view(value: bool | int | None) -> None:
    if value:
        print("true", repr(value))
    else:
        print("false", repr(value))
    if value is not None and not isinstance(value, bool):
        print(value + 1)


def run() -> None:
    view(True)
    view(False)
    view(None)
    for n in [-(2**123), -(2**62), -(2**59) - 1, -(2**59), -1, 0, 1, 2**59 - 1, 2**59, 2**62, 2**105]:
        result = choose(True, n)
        if result:
            print(n)
        view(result)
        view(choose(False, n))


run()
