# Intentionally no module docstring or assignments. Decorator application
# is the only reason to retain an entry initializer here.
from typing import Callable


def replace(fn: Callable[[int, str], None]) -> Callable[[], None]:
    print("apply")

    def invoke() -> None:
        fn(2, "é")

    return invoke


def factory() -> Callable[[Callable[[int, str], None]], Callable[[], None]]:
    print("factory")
    return replace


@factory()
def display(count: int, name: str) -> None:
    for _ in range(count):
        print(f"{name}!")


@factory()
def unused(count: int, name: str) -> None:
    print("unreached", name, count)


if __name__ == "__main__":
    display()
