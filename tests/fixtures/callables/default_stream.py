from typing import Callable


def both(encoding: str | None = None, errors: str | None = None) -> str:
    if encoding is None:
        return "none"
    return encoding


def invoke(f: Callable[[], str]) -> str:
    return f()


print(invoke(both))
print(both("UTF-8", "strict"))
