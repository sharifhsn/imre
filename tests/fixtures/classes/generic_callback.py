"""Keep each class parameter attached to its original Generic declaration."""

from typing import Any, Callable, Generic, TypeVar


Input = TypeVar("Input", contravariant=True)
Output = TypeVar("Output", covariant=True)


class Parent(Generic[Output]):
    def marker(self) -> int:
        return 7


class Converter(Parent[Output], Generic[Input, Output]):
    fn: Callable[[Input], Output]

    def __init__(self, fn: Callable[[Input], Output]) -> None:
        self.fn = fn

    def convert(self, value: Input) -> Output:
        return self.fn(value)


def echo(x: Any) -> Any:
    return x


def run() -> None:
    converter = Converter(echo)
    print(converter.marker())
    print(converter.convert("word"))
    print(converter.convert(42))
    print(converter.convert(None))


run()
