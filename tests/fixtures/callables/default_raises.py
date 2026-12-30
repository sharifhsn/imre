from typing import Callable


def maybe(name: str, prefix: str = "prefix", fail: bool = True) -> str:
    print("call", name, prefix)
    if fail:
        raise ValueError(prefix + name)
    return name


def run(f: Callable[[str], str]) -> None:
    try:
        print(f("bad"))
    except ValueError as exc:
        print("caught", str(exc))


run(maybe)
print(maybe("ok", fail=False))
