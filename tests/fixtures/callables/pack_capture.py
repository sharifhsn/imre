from typing import Callable


def render(labels: tuple[str, ...]) -> str:
    return "/".join(labels)


def capture(*args: str) -> Callable[[], str]:
    def build() -> str:
        return render(args)

    return build


def show() -> None:
    first = capture("left", "right")
    empty = capture()
    last = capture("λ")
    print(first(), empty(), last(), first())


show()
