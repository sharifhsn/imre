from typing import Any


def call(fn: Any) -> Any:
    if callable(fn):
        return fn()
    return "fallback"


def fail() -> Any:
    print("failed")
    raise LookupError("missing")


def text() -> str:
    print("text")
    return "result"


def select() -> Any:
    return text


try:
    print(call(fail))
except LookupError as exc:
    print("caught", exc)
print(call(None), call(call(select)), text())
