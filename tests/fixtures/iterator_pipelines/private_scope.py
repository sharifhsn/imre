from gettext import gettext as _


def label(x: int) -> int:
    return x + 2


def example() -> None:
    print([_ + "!" for _ in [_("translated")]])
    print([_ for _ in range(2) for _ in range(_ + 1)])
    print([[_ for _ in range(_ + 1)] for _ in range(3)])
    print([label + 2 for label in range(label(1))])
    print(label(3), _("ok"))


example()
