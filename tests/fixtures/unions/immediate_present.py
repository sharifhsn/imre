class Task:
    label: str | None

    def __init__(self, label: str | None):
        self.label = label


def direct(item: Task) -> str:
    shown = "missing"
    if item.label is not None:
        shown = item.label
    return shown.upper()


print(direct(Task("hello")), direct(Task(None)), direct(Task("")))


def early(item: Task) -> str:
    shown = "missing"
    if item.label is None:
        return shown
    shown = item.label
    return shown.upper()


print(early(Task("hello")), early(Task(None)), early(Task("")))


def inverted(item: Task) -> str:
    shown = "missing"
    if item.label is None:
        return shown
    else:
        shown = item.label
    return shown.upper()


print(inverted(Task("hello")), inverted(Task(None)), inverted(Task("")))
