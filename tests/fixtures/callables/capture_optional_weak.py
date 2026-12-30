from typing import Callable
import weakref


class Box:
    def __init__(self, name: str):
        self.name = name


def get(item: Box | None) -> Callable[[], str]:
    if item is None:
        item = Box("alternate")

    def read() -> str:
        return item.name

    return read


class Watch:
    def __init__(self, item: Box):
        self.item: Box = weakref.proxy(item)


def create(watches: list[Watch], label: str) -> Callable[[], str]:
    subject = Box(label)
    watches.append(Watch(subject))
    read = get(subject)
    subject.name = "changed " + subject.name
    return read


def exercise(label: str) -> Watch:
    watches: list[Watch] = []
    read = create(watches, label)
    if read() != watches[0].item.name:
        raise AssertionError("not same record")
    return watches[0]


def test() -> None:
    expired = 0
    for i in range(750):
        observer = exercise(str(i))
        try:
            print("retained", observer.item.name)
        except ReferenceError:
            expired += 1
    print("expired", expired)


test()
