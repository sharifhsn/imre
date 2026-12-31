from typing import Any, Callable


def write(label: str = "none", size: int = 3, **extra: Any) -> str:
    return label + ":" + str(size) + "/" + str(len(extra))


def emit(**fields: Any) -> str:
    def render() -> str:
        return write(**fields)
    return render()


print(emit(label="up", priority=2))
print(emit(priority=3))
print(emit(label="down"))
