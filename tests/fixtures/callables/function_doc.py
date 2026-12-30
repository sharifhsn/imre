from typing import Any, Callable


def announce(operation: Callable[..., Any]) -> None:
    print(operation.__name__, operation.__module__, operation.__qualname__)
    doc = operation.__doc__
    if doc is None:
        print("none")
    else:
        print(repr(doc))


def run(text: str) -> str:
    """说明.

    More words.
    """
    return text.upper()


def idle() -> None:
    pass


announce(run)
announce(idle)
