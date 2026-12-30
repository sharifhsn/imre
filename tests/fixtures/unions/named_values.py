def emit(pattern: str, field: int | str | tuple[int, int, int]) -> None:
    print(pattern.format(x=field, other="done"))


template = "{other} {x!s} {x} {x!r} {x!r:}"
emit(template, "b'égin\n")
emit(template, 0)
emit(template, -274)
emit(template, 123456789123456789123456789123456789)
emit(template, (5, -1, 123456789123456789123456789123456789))
emit("no fields", (1, 2, 3))
emit("{{nested}} {x!s}", "東京")


def print_arg(t: str, v: int | tuple[int, int] | str) -> None:
    print(t.format(value=v))


for i in range(8):
    print_arg("{value!r}", i)
    print_arg("{value!s}", (i, i - 2))
    print_arg("{value!s}", "a" * i)
