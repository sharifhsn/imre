from typing import Any, Callable


def write(label: str | None = None, prompt: bool | str = False, size: int = 3, **extra: Any) -> str:
    name = label if label is not None else "?"
    if isinstance(prompt, str):
        return name + "|" + prompt + "/" + str(len(extra))
    return name + "/" + str(len(extra))


def emit(**fields: Any) -> str:
    return write(**fields)


print(emit(label="réf", priority=1))
print(emit(prompt="Go?", label="other"))
print(emit())
