from enum import Enum
from typing import Any, Callable


class Marker(Enum):
    MISSING = object()
    OTHER = object()


ALIAS = Marker.MISSING


class Other(Enum):
    MISSING = object()


def show(value: Marker = Marker.MISSING, *, flag: Marker | None = ALIAS) -> None:
    print(value is ALIAS, value is flag, flag is None)


def option(value: Any | Callable[[], Any] | None = ALIAS) -> None:
    print(value is ALIAS, Marker.OTHER is not value, Other.MISSING is value)


show()
show(Marker.OTHER)
show(flag=None)
option()
option(None)
option(Marker.OTHER)
option(Other.MISSING)
