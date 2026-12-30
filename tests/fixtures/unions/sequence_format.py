from collections.abc import Sequence
from gettext import gettext as _


class Parser:
    def display(self, decls: Sequence[str]) -> None:
        print(_("Options {decls!r}").format(decls=decls))

    def reject(self, decls: Sequence[str]) -> None:
        raise TypeError(_("Options {decls!r}").format(decls=decls))


def test(decls: Sequence[str]) -> None:
    print(_("All {x!s} again {x!r} plain {x}").format(x=decls))


def integers(decls: Sequence[int]) -> None:
    print(_("All {decls!r}").format(decls=decls))


def show(items: Sequence[str], fmt: str) -> None:
    print("all {items!r} {items!s} {items!a} {items}".format(items=items))
    print(fmt.format(items=items))


try:
    Parser().reject(["a'b", "\n", "é"])
except TypeError as error:
    print(str(error))
test(["abc", "x"])
test(("hi",))
test(())
integers([1, 2, 3])
integers((3, 2, 1))

print('{x}'.format(x=[1]))
parser = Parser()
parser.display(["a", "c"])
parser.display(("a", "c"))
show(["x", "é"], "{items}")
show(("x", "é"), "{items!r}")
try:
    show(("hold",), "{unknown}")
except KeyError as missing:
    print(str(missing))
