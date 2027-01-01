from functools import update_wrapper


class Label:
    def __init__(self, text: str) -> None:
        self.text = text


def original(n: int) -> int:
    return n + 3


def outer(n: int) -> int:
    return n * 2


def run() -> None:
    original.labels = [Label("base")]
    outer.labels = [Label("old")]
    outer.keep = [Label("keep")]
    print(update_wrapper(outer, original) is outer)
    outer.labels.append(Label("shared"))
    print(outer(4), outer.__name__, outer.__wrapped__(4))
    print(outer.labels[0].text, original.labels[1].text, outer.keep[0].text)
    del outer.labels
    print(hasattr(outer, "labels"), hasattr(original, "labels"))
    original.__name__ = "renamed"
    print(outer.__name__, original.__name__)
    print(update_wrapper(outer, original, updated=()) is outer)
    print(outer.__name__, hasattr(outer, "labels"))


run()
