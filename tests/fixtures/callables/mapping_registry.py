from collections.abc import Callable, Mapping


def one() -> int:
    return 1


def plus(n: int = 3) -> int:
    return n + 10


handlers: Mapping[str, Callable[[], int]] = {"a": one, "b": plus}
print(handlers["a"](), handlers["b"]())
print(handlers["a"] is one, handlers["b"] is plus)
for key in handlers:
    print(key, handlers[key]())
print(handlers.get("missing") is None)
