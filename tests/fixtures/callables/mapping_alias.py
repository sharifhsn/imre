from collections.abc import Callable, Mapping


def one() -> int:
    return 1


def plus(n: int = 3) -> int:
    return n + 10


def update(owner: dict[str, Callable[[], int]]) -> Callable[[], int]:
    print("update")
    owner["a"] = plus
    return one


def run(owner: dict[str, Callable[[], int]]) -> None:
    view: Mapping[str, Callable[[], int]] = owner
    saved = view["a"]
    print(view["a"]())
    selected = view.get("a", update(owner))
    if selected is not None:
        print(selected(), selected is plus)
    print(view["a"](), saved(), saved is one)
    fallback = view.get("missing", update(owner))
    if fallback is not None:
        print(fallback())


run({"a": one})
