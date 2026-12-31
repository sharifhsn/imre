from typing import Any, Callable


def sample(x: int) -> int:
    return x + 3


def label(seed: str | Callable[..., Any] | None) -> str:
    if isinstance(seed, str):
        print('string')
    else:
        seed = None

    def build(other: str) -> str:
        if seed is not None:
            result = seed
        else:
            result = other
        return result.lower()

    return build("default")


print(label("NAMED"), label(sample), label(None), label(""))
