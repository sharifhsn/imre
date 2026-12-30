from typing import Callable


class Engine:
    def __init__(self, offset: int):
        self.offset = offset

    def eval(self, item: int) -> int:
        return self.offset + item


def identity(item: int) -> int:
    return item


def reverse(item: int) -> int:
    return -item


def write(fn: Callable[[int], int], label: str) -> None:
    if not hasattr(fn, "notes"):
        fn.notes = []
    fn.notes.append(label)
    print(fn.__name__, fn.notes[0])


def send(owner: Callable[[int], int], other: Callable[[int], int]) -> None:
    print(other(5))
    write(owner, "ready")


def call(operation: Callable[[int], int], destination: Callable[[int], int]) -> None:
    send(other=operation, owner=destination)


def run() -> None:
    value = Engine(7)
    call(value.eval, identity)


run()
