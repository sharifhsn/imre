from typing import TypeVar, Union


T = TypeVar("T")


def display(value: T, default: bool) -> T | str:
    if default:
        return "missing"
    return value


def flag(value: T, default: bool) -> str | T:
    if default:
        return "unset"
    return value


def choose(items: list[T], default: bool) -> Union[None, T]:
    if default:
        return None
    return items[0]


def label(value: T) -> Union[T, str]:
    return str(value)


def unchanged(value: T) -> bytes | T:
    return value


for default in [True, False]:
    print(display(b"payload", default))
    print(flag(True, default))
    print(choose([42], default))
print(label(123), unchanged(88))
