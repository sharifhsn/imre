from collections.abc import Callable


def label(transform: Callable[[dict], str] | None = None) -> str:
    if transform is None:
        return "unset"
    return transform({"name": "saved"})


def choose():
    return label(None)


print(choose())
