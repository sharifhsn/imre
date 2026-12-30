from typing import Callable
import weakref


class Link:
    label: str
    action: Callable[[int], int] | None

    def __init__(self, name: str, fn: Callable[[int], int] | None):
        self.label = name
        self.action = fn


class Watch:
    def __init__(self, node: Link):
        self.item: Link = weakref.proxy(node)


def add(fn: Callable[[int], int], item: Link) -> None:
    if not hasattr(fn, "hooks"):
        fn.hooks = []
    fn.hooks.append(item)


def configure(owner: Callable[[int], int], target: Callable[[int], int]) -> Watch:
    item = Link("event", target)
    add(owner, item)
    return Watch(item)


def inspect_fn(fn: Callable[[int], int]) -> None:
    for link in fn.hooks:
        cb = link.action
        if cb is not None:
            print(link.label, cb is fn, cb(9))


def advance(x: int) -> int:
    return x + 1


def twice(x: int) -> int:
    return x * 2


def alive(w: Watch) -> None:
    try:
        print("live", w.item.label)
    except ReferenceError:
        print("expired")


def run() -> None:
    watch = configure(advance, twice)
    other = configure(twice, advance)
    inspect_fn(advance)
    alive(watch)
    inspect_fn(twice)
    alive(other)


run()
