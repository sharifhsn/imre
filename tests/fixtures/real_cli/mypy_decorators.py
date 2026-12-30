"""Exercise unmodified decorators from Black's installed dependency."""

from typing import Generic, TypeVar

from mypy_extensions import mypyc_attr, trait


@trait
class Sample:
    def answer(self) -> int:
        return 42


@mypyc_attr(patchable=True)
def wrapped(value: int) -> int:
    return value + 1


T = TypeVar("T")


@mypyc_attr(allow_interpreted_subclasses=True)
class Visitor(Generic[T]):
    def width(self, text: str) -> int:
        return len(text)


@trait
class Code(Visitor[int]):
    def answer(self) -> int:
        return self.width("hello") + 1


print(Sample().answer(), wrapped(5))
print(Code().width("abc"), Code().answer(), isinstance(Code(), Visitor))
