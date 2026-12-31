from typing import Callable, Optional, TypeVar, Union


T = TypeVar("T")


def keep(value: T, extra: T | str | None = None) -> T:
    print(extra)
    return value


def maybe(value: Optional[T] = None) -> Optional[T]:
    return value


print(keep(42), keep(43, "other"), keep(44, None))
print(maybe(), maybe(7), maybe(None))


def value_or(first: T | None, other: T) -> T:
    if first is not None:
        return first
    return other


def echo(value: Union[str, None, T] = None) -> T | str | None:
    return value


print(value_or(None, 4), value_or(8, 2))
print(echo(), echo("yes"), echo(None))


def convert(value: str, fn: Callable[[str], T]) -> T:
    return fn(value)


def parse(value: str) -> int:
    return int(value)


print(convert("42", parse))


def when(condition: bool, example: T, default: T | None = None) -> T | None:
    if condition:
        return example
    return default


print(when(False, 5), when(False, 6, 9), when(True, 14, None))


def with_parser(text: str, fallback: T, fn: Callable[[str], T] | None = None) -> T:
    if fn is None:
        return fallback
    return fn(text)


def number(text: str) -> int:
    return int(text)


print(with_parser("21", 2), with_parser("21", 2, number))
print(with_parser("21", 2))
print(with_parser("21", 2, number))
print(with_parser("21", 3, None))
