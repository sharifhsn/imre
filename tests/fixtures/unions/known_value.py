from typing import Never


def fail() -> Never:
    raise AssertionError("bad")


def save(flag: bool, choice: str | None, as_bytes: bool) -> str | bytes | None:
    value: str | None
    if choice is not None:
        value = choice
    elif flag:
        value = "coffee"
    else:
        fail()
    target: str | bytes
    if value is not None and as_bytes:
        target = value.encode("utf-8")
    else:
        target = value
    return target


def show(value: str | bytes | None) -> None:
    if value is None:
        print("none")
    elif isinstance(value, str):
        print(value)
    else:
        print(value.decode("utf-8"))


show(save(True, None, True))
show(save(True, "milk", False))
