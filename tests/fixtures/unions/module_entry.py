import sys
from sys import modules
from types import ModuleType


def fallback() -> str:
    print("fallback")
    return "wrong"


def choose(current: ModuleType | None = None) -> None:
    if current is None:
        current = sys.modules["__main__"]
    print(current.__name__, current.__file__ == __file__, current.__package__)
    print(current is modules["__main__"])
    print(getattr(current, "__package__", fallback()))


entry = modules["__main__"]
print(entry is sys.modules["__main__"])
choose()
choose(entry)
