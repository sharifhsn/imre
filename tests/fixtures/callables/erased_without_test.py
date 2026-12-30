from typing import Any


def job() -> Any:
    return 23


def see(x: Any) -> None:
    print(type(x).__name__, bool(x))


see(job)
