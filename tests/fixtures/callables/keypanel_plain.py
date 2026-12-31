from typing import Any


class Panel:
    def __init__(self, title: str, label: str | None = None, prompt: str | bool = False, size: int = 4, **rest: Any) -> None:
        self.title = title
        self.label = label
        self.prompt = prompt
        self.size = size
        self.extra = len(rest)

    def show(self) -> str:
        name = self.label if self.label is not None else "none"
        current = self.prompt
        tag = current if isinstance(current, str) else "-"
        return self.title + "|" + name + "|" + tag + ":" + str(self.size) + "+" + str(self.extra)


def present(title: str, klass: type[Panel] | None = None, **values: Any) -> str:
    if klass is None:
        klass = Panel
    return klass(title, **values).show()


print(present("one", label="first", priority=7))
print(present("two", prompt="enter", label="second"))
print(present("three"))
