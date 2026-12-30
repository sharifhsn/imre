from typing import Any, Callable


def left() -> Any:
    print("L")
    return 11


def right() -> Any:
    print("R")
    return "text"


def identity(fn: Any) -> Any:
    return fn


def call(fn: Any) -> Any:
    if callable(fn):
        return fn()
    return "fallback"


def label(s: str = "default") -> Any:
    print("label")
    return s


def send(f: Callable[[], Any]) -> None:
    item = identity(f)
    print(call(item), f())


send(left)
send(label)
print(label("full"))


def add(fn: Callable[[], Any], tag: str) -> None:
    if not hasattr(fn, "labels"):
        fn.labels = []
    fn.labels.append(tag)


def use(item: Any) -> None:
    if callable(item):
        add(item, "x")
        print(item.labels, item())


add(left, "begin")
use(identity(left))
use(identity(right))
use(None)
