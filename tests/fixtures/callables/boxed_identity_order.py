from typing import Any, Callable


def count() -> int:
    print("count")
    return 42


def title() -> str:
    print("title")
    return "snow 雪"


def source() -> Any:
    print("source")
    return title


def target() -> Callable[[], str]:
    print("candidate")
    return title


print(source() is target())
print(target() is source())


def compare(x: Any | None) -> None:
    print(x is count, count is x, x is not title, title is not x)


compare(count)
compare(title)
compare(42)
compare(None)
compare("snow 雪")


def pick(val: int = 3) -> Any:
    return val


def check(x: Any) -> None:
    print(pick is x, x is not pick)


def send(fn: Callable[[], Any]) -> None:
    check(fn)


send(pick)
check(title)
