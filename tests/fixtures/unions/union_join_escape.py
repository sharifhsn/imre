from typing import Any, Callable


def sample(x: int) -> int:
    return x + 3


def label(seed: str | Callable[..., Any] | None) -> Callable[[str], str]:
    if callable(seed):
        seed = None

    def build(other: str) -> str:
        if seed is not None:
            result = seed
        else:
            result = other
        return result.lower()

    return build


a = label("NAMED")
b = label(sample)
c = label(None)
print(a("alt"), b("alt"), c("new"), a("again"))
