from typing import Union


def keep(value: tuple[int, int] | str | int | None = None) -> Union[int, None, str, tuple[int, int]]:
    return value


def print_value(value: int | tuple[int, int] | str | None = None) -> None:
    print(bool(value))
    if value is None:
        print("absent")
    elif isinstance(value, tuple):
        print(value[0], value[1])
    elif isinstance(value, str):
        print("text", len(value))
    else:
        print("number", value)


print_value(keep())
print_value(keep(None))
print_value(keep(""))
print_value(keep("ok"))
print_value(keep(0))
print_value(keep(7))
print_value(keep((99, 1)))


def display(value: int | tuple[int, int, int] | str) -> str:
    if isinstance(value, str):
        return value.upper()
    elif isinstance(value, int):
        return str(value + 1)
    else:
        a, b, c = value
        return str(a + b + c)


print(display(0), display("yes"), display((1, 2, 3)))
print(display(-7), display(123456789012345678901234567890))


def show(value: int | str):
    if isinstance(value, str):
        print("word", str(value))
    else:
        print("num", value + 1)


show(2)
show("3")
