import sys
from types import ModuleType


def inspect(module: ModuleType) -> None:
    print(module.__name__)
    print(module.__package__ is None)
    print(getattr(module, "__file__", None) == __file__)


inspect(sys.modules["__main__"])
entry = sys.modules["__main__"]
inspect(entry)
