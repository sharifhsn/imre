from typing import Any, Callable


def destination() -> int:
    return 3


def relay(callback: Callable[..., Any], /, *args: Any, **kwargs: Any) -> Any:
    return callback(*args, **kwargs)


for i in range(3):
    try:
        if i == 0:
            print(relay(destination, 1))
        elif i == 1:
            print(relay(destination, 1, name=2))
        else:
            print(relay(destination, spelling="wrong"))
    except TypeError as e:
        print(str(e))
