import typing as t

F = t.TypeVar("F", bound="t.Callable[..., t.Any]")


def show(n: int) -> str:
    return str(n + 7)


def relay(fn: F) -> F:
    return fn


def apply(fn: F, value: int) -> str:
    call: t.Callable[[int], str] = fn
    return call(value)


print(relay(show) is show, relay(show) is relay(show))
