from typing import Any


class Converter:
    def __init__(self, name: str) -> None:
        self.name = name


class Alternate(Converter):
    pass


def resolve(
    arg: type[Any] | Converter | None, fallback: tuple[type, ...]
) -> type | tuple[type[Any], ...] | Converter | None:
    if arg is not None:
        return arg
    if fallback:
        return fallback
    return None


def describe(value: Converter | tuple[type, ...] | type | None) -> None:
    print(value is None, isinstance(value, type), isinstance(value, tuple), isinstance(value, Converter))
    if value is None:
        print("missing")
    elif isinstance(value, tuple):
        print("group", len(value), bool(value))
        for member in value:
            print(member.__name__)
    elif isinstance(value, Converter):
        print("converter", value.name, isinstance(value, Alternate))
    else:
        print("class", value.__name__, value is int)


types: tuple[type, ...] = (str, bool)
empty: tuple[type, ...] = ()
arg: Converter = Alternate("alternate")
describe(resolve(None, empty))
describe(resolve(None, types))
describe(resolve(Converter("original"), types))
describe(resolve(arg, types))
describe(resolve(int, empty))
describe(resolve(Converter, types))
describe(empty)


class Marker:
    pass


def inspect_class(value: type | Marker) -> None:
    print(repr(value))
    print([value])
    print(bool(value), isinstance(value, str))


inspect_class(int)
inspect_class(Marker)


def nullable(handle: type | None) -> type | Converter | None:
    return handle


def original(value: type | Converter | None) -> type | None:
    if isinstance(value, Converter):
        print("removed", value.name)
        return None
    return value


class Skip(Converter):
    def __bool__(self) -> bool:
        print("checked", self.name)
        return False


def truth(value: Converter | type) -> bool:
    return bool(value)


skip: Converter = Skip("skip")
print(truth(skip), truth(arg), truth(Converter))
print(original(nullable(None)) is None, original(nullable(str)) is str)
print(original(skip) is None)
