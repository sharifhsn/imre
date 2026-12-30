from typing import Generic, TypeVar, Union


A = TypeVar("A")
B = TypeVar("B")
T = TypeVar("T")


class Converter(Generic[A, B]):
    pass


class ToInt(Converter[int, str]):
    def convert(self, value: str) -> int:
        return int(value)


class ToText(Converter[str, str]):
    pass


def choose(value: T, cls: Converter[T, str] | type[T] | None = None) -> T:
    if cls is None:
        print("absent")
    else:
        print("present")
    return value


print(choose(11))
print(choose(19, ToInt()))


def apply(value: str, spec: Converter[T, str]) -> T:
    return spec.convert(value)


print(apply("42", ToInt()))


def select(spec: type[T] | Converter[T, str] | None, value: T) -> T:
    return value


print(select(ToText(), "first"))


def make(spec: type[T]) -> T:
    return spec()


print(make(ToInt).convert("11"))


def construct(spec: type[T] | None = None) -> T | None:
    if spec is None:
        return None
    return spec()


print(construct() is None, construct(ToInt) is not None)
created = construct(ToInt)
if created is not None:
    print(created.convert("52"))


def same(value: T, cls: Converter[T, str] | type[T] | None = None) -> T:
    return value


print(same(ToInt(), ToInt).convert("13"))


def convert(spec: Union[None, type[T], Converter[T, str]], value: T) -> T:
    return value


print(convert(ToInt(), 3))
