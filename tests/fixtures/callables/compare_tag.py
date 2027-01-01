from typing import Callable


def name() -> str:
    print("name")
    return "plus"


def selected(choice: str | Callable[[int], int] | None) -> None:
    print(choice == name(), name() != choice)
    if choice is None:
        return
    if choice == "plus":
        print("matched")
    elif callable(choice):
        print(choice(7))


def plus(n: int) -> int:
    return n + 1


selected(None)
selected("plus")
selected("other")
selected(plus)
