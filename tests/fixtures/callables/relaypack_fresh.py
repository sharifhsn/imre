from typing import Any, Callable


def destination(*items: Any, **opts: Any) -> Any:
    opts["changed"] = 9
    return len(opts)


def relay(callback: Callable[..., Any], /, *args: Any, **kwargs: Any) -> Any:
    return callback(*args, **kwargs)


print(relay(destination, 3, "Δ", mark=2, title="é"))
print(relay(destination))
print(relay(destination, 4, callback=5))
