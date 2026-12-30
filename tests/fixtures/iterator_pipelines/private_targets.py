import math
from gettext import gettext as _


def plus(x: int) -> int:
    return x + 1


def exercise(n: int) -> None:
    print(_("before"))
    print([_ + 1 for _ in range(n)])
    print([math.upper() for math in ["a", "b"]])
    print([plus * 2 for plus in range(plus(n)) if plus % 2 == 0])
    print(sum(_ for _ in range(n)))
    print([_ + z for _ in range(n) for z in range(_)])
    print([x for _, x in enumerate(["alpha", "beta"]) if _])
    print(_("after"), plus(3), math.sqrt(4.0))


exercise(0)
exercise(5)
print([_ for _ in [1, 4, 9]])
print(_("module"))
