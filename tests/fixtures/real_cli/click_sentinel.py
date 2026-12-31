"""Exercise Click's unmodified sentinel module separately from its CLI."""

from _utils import Sentinel, UNSET, FLAG_NEEDS_VALUE
from copy import copy, deepcopy
import typing as t

print(UNSET is Sentinel.UNSET, FLAG_NEEDS_VALUE is not UNSET)
print(UNSET.name, str(UNSET), repr(FLAG_NEEDS_VALUE))
print(UNSET.value is UNSET.value, UNSET.value is FLAG_NEEDS_VALUE.value)
print(Sentinel(UNSET.value) is UNSET, copy(UNSET) is UNSET)
print(deepcopy(FLAG_NEEDS_VALUE) is FLAG_NEEDS_VALUE)


class Setting:
    def __init__(self, default: t.Any | t.Callable[[], t.Any] | None = UNSET) -> None:
        self.explicit = default is not UNSET
        self.default = default

    def report(self) -> None:
        print(self.explicit, self.default is UNSET, FLAG_NEEDS_VALUE is self.default, self.default is None)


def factory() -> t.Any:
    return "computed"


Setting().report()
Setting(None).report()
Setting(FLAG_NEEDS_VALUE).report()
Setting("literal").report()
Setting(factory).report()
Setting(UNSET).report()
