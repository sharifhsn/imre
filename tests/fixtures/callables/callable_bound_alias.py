from typing import Callable as Action, Any as Result, TypeVar as Parameter

F = Parameter("F", bound="Action[..., Result]")


def show(n: int) -> str:
    return str(n + 7)


def relay(fn: F) -> F:
    return fn


def apply(fn: F, value: int) -> str:
    call: Action[[int], str] = fn
    return call(value)


print(apply(relay(show), 8))
