"""A field read retains its target across side effects in call arguments."""

from typing import Callable


def identity(value: int) -> int:
    return value


def twice(value: int) -> int:
    return value * 2


class Holder:
    fn: Callable[[int], int]

    def __init__(self) -> None:
        self.fn = identity


class Pipeline:
    callback: Callable[[int], int] | None
    handlers: list[Callable[[int], int]]

    def __init__(self, callback: Callable[[int], int] | None = None) -> None:
        self.callback = callback
        self.handlers = []

    def convert(self, value: int) -> int:
        callback = self.callback
        if callback is None:
            return value
        return callback(value)


def replace(owner: Holder) -> int:
    owner.fn = twice
    return 7


def run() -> None:
    holder = Holder()
    print(holder.fn(4), holder.fn(replace(holder)), holder.fn(7))
    empty = Pipeline()
    print(empty.callback is None, empty.convert(11))
    pipeline = Pipeline(twice)
    print(pipeline.convert(7))
    alias = pipeline.handlers
    alias.append(identity)
    alias.append(twice)
    print(pipeline.handlers[0](5), pipeline.handlers[1](5))
    pipeline.callback = None
    print(pipeline.convert(7))
    pipeline.callback = holder.fn
    print(pipeline.convert(7))


run()
